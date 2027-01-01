//! `ai.proc`: a program, an argv, a deadline, and a group to end it with.
//!
//! Two capabilities, and the difference between them is the whole point.
//!
//! - [`Workspace::run`] takes an **argv**. There is no string that a shell
//!   re-reads, so `["ls", ";", "rm", "-rf", "/"]` is `ls` with four arguments
//!   and nothing else happens. A caller that wants a command line wants
//!   [`Workspace::bash`], which is a different function with a different cost.
//! - [`Workspace::bash`] takes a **script**, parses it with
//!   [`crate::replen_shell`], checks every command and every redirect target through the
//!   broker, and only then runs it. It does not hand the string to a shell:
//!   [`crate::replen_shell`] already decided where each command ends, so the harness
//!   executes exactly what was checked. That is the "allowlist and shell
//!   disagree" bug removed structurally rather than by care - there is no
//!   second parser whose reading could differ.
//!
//! # No shell this module constructs
//!
//! [`Workspace::bash`] never starts a shell: it checks every command and then
//! executes the programs directly. One [`Command::new`] call exists, in
//! `Workspace::spawn_stage`, and it is handed an absolute path and an argv;
//! `proc_never_spawns_a_shell` reads this file's own source and counts every
//! way a `Command` can start a program, which is the structural form of the
//! rule rather than a promise.
//!
//! That is a statement about a shell this module *builds*, not about a shell a
//! caller names. [`Workspace::run`] executes `["/bin/bash", "-c", "..."]` when
//! the broker allows the file: the argv is run verbatim, and what the shell
//! does with its command string is the shell's business. The nesting refusal
//! belongs to [`Workspace::bash`], because that is the call whose contract is
//! "every command was checked"; a caller that wants a shell says so through
//! `run`, and a grant for a shell is a grant for what it runs (see "What
//! authorising a program means").
//!
//! The parser refuses a shell before this module ever sees a program: a program
//! whose written or resolved name is a shell, or whose located name or
//! arguments reach a multi-call binary's shell applet, is a
//! [nesting](crate::replen_shell::HazardKind::Nesting) hazard, whatever its argv.
//! `bash -c` is a command string, `bash run.sh` is a script file, and `bash`
//! alone, `bash -s`, or a shell with a pipe or a redirect on its input is a
//! script on standard input - three spellings of the same second parser.
//! `busybox hush` and a link named `hush` to busybox are the same applet, and
//! the located name is what the kernel dispatches on, so both are refused.
//! `busybox_main` shifts one argument and dispatches again, so the applet can be
//! reached through stacked prefixes - `busybox busybox hush` - and the check
//! follows every one of them to the first name that is not a prefix.
//! Enumerating the stdin spellings would be a sample that a new flag walks
//! around, so the program is the refusal. `bash run.sh` is
//! refused for the same reason, which is why the refusal offers "write the
//! commands in this script" rather than a shell command that would also be
//! refused.
//!
//! The name is not the program, so the check is a resolution rather than a list
//! of spellings: `/usr/bin/rbash` is a link to `bash`, and a policy allowing
//! exactly that link would otherwise run `bash -c`. The parser resolves an
//! absolute path to its canonical form; `Workspace::check_script` resolves
//! every program the same way, links and all, so a link inside the workspace is
//! refused even when the script named it relative to it.
//!
//! What no name check can see is the wrapper class: a *copy* of a shell under an
//! unrelated name, a hardlink (which `fs::canonicalize` does not collapse),
//! `env`, `nice`, `timeout`, `setsid`, a `#!` line and `find -exec`. The list of
//! names a shell may be called is a **sample, not a closure** - `nu`, `elvish`,
//! `xonsh` and `osh` are shells it does not hold - and that gap is the same
//! class. Those forms run the program they are given, and `docs/permissions.md`
//! says so: a grant for a program is a grant for what that program runs, and
//! the sandbox (R2.8) is the boundary around the call.
//!
//! # The check and the syscall name one file
//!
//! `Command::new` resolves a slash-less program through the child's `PATH`,
//! which would be a second resolution *after* the broker has been asked about
//! the name: a policy allowing `git` would be answered about `git`, and the
//! kernel would run whatever `PATH` pointed at. So `argv[0]` is resolved here,
//! once, to its canonical path: `PATH` search or workspace root first, then
//! every symlink followed, so the result has no link left for the kernel to
//! re-read. That one path is the resource the broker is asked about and the
//! path `Workspace::spawn_stage` executes. A rule therefore names the file,
//! not the spelling that reached it: `/bin/echo` is `/usr/bin/echo` on a
//! merged-`/usr` system, and a rule for `/bin/echo` matches nothing there.
//! The child's `argv[0]` is the located path, before the links were followed:
//! it selects no file, and a multi-call binary dispatches on it - Nix's
//! coreutils is one executable behind a link per applet, and running it as
//! `coreutils` starts nothing - so the located name stays there while the
//! canonical path is what executes. `.` components, repeated separators and a
//! trailing separator are removed before the question, because they name the
//! same file, and that is the name the applet check reads: `./sh/` is the `sh`
//! applet to the kernel once the separator is gone, not the empty name a plain
//! `rsplit('/')` sees. `..` is refused by
//! [`CommandResource`] rather than collapsed,
//! because in front of a symlink it does not name the parent. A `NAME=value`
//! prefix cannot reopen the gap either: the names that decide which program or
//! library loads - `PATH`, `LD_*`, `BASH_ENV`, the interpreter module paths -
//! are refused, because a rule about a name is not a rule about the code those
//! variables would choose.
//!
//! What that leaves is a real window, and it is R2.8's. The kernel resolves the
//! canonical path again at `execve`, so a rename or a mount that replaces a
//! component of that path - or the file itself - between the check and the
//! spawn makes the exec a second resolution. `std::process::Command` starts a
//! program by path, and the workspace lint forbids the direct system call that
//! would hand the kernel an open descriptor instead. A symlink *flipped* after
//! the check is not in that window: it was followed before the broker was
//! asked, and the path that runs does not pass through it. The window that
//! remains is the same one containment has at write time, and landlock (R2.8),
//! not this decision, is what holds at exec time.
//! `proc_bash_runs_the_file_it_checked_after_a_flip` is the witness for the
//! closed half.
//!
//! # What authorising a program means
//!
//! The `proc.exec` resource is the canonical absolute path and its argv; a rule
//! naming the bare name `git` or `rustfmt` matches nothing, which
//! `docs/permissions.md` states. What the rule cannot mean is "this program
//! and no other": a program may run another program, and several do so from
//! configuration the caller can write. `git` reads the repository's
//! `.git/config` and the user's config, and `core.fsmonitor`, `core.hooksPath`,
//! `core.sshCommand`, `diff.external` and `alias.*` name programs; `env`,
//! `nohup` and `xargs` exec their arguments. A grant for `/usr/bin/git` is
//! therefore a grant for what that repository's git chooses to run, with or
//! without an assignment in the call. The reserved-assignment list below closes
//! the variables this module can name, not that class: the program decides what
//! it runs, and the sandbox (R2.8) is the boundary around the call, not the
//! policy.
//!
//! # A hazard is a refusal, not a guess
//!
//! [`crate::replen_shell::Script::is_determined`] is false when the shell would expand
//! something this call cannot know: a variable, a glob, a command
//! substitution, a heredoc, a `bash -c`. The call is refused, and the refusal
//! names the line and the reason. `$HOME` is never resolved to a path, `*.rs`
//! is never resolved to a file list, and `bash -c "rm -rf /"` is never treated
//! as an ordinary argument.
//!
//! # A process that stays in the group ends with it
//!
//! Every child is spawned into a process group - the first stage of a pipeline
//! with `process_group(0)`, so the group id is its own pid, and the rest join
//! that group. Teardown signals `-pgid`, which is the only way to reach a
//! grandchild: `Child::kill` reaches the child and nothing it started. The
//! wait is a condition wait on a channel fed by a thread that reaps, bounded by
//! a [`Deadline`]; a wait that runs out signals the group and reaps its direct
//! children, so a call that timed out returns after the processes that stayed
//! in its group have been **signalled** and its direct children reaped. A
//! grandchild is signalled too, but the kernel delivers `-pgid` to it
//! asynchronously: it can still be running for a moment after the direct child
//! has been reaped. `proc_run_kills_a_grandchild_at_the_deadline` polls a
//! bounded grace before it asserts the death, because the guarantee here is a
//! signal, not a synchronous wait on every member.
//!
//! That is the limit, and it is a real one: a child that leaves the group -
//! `setsid`, a daemon that detaches, a service manager - is not reached by
//! `-pgid` and outlives the call. The `proc.run` description says so instead of
//! claiming otherwise, and
//! `proc_run_does_not_reach_a_child_that_leaves_the_group` is the witness. The
//! guarantee that nothing survives the turn is the sandbox's (R2.8), which is a
//! containment boundary; a process group is teardown, not containment.
//!
//! Output is drained by threads from the moment the child exists. A pipe that
//! nobody reads fills at 64 KiB and the child blocks forever, which would turn
//! a chatty program into a hang that looks like the program's fault.
//!
//! # What is inherited
//!
//! The environment is [`EnvPolicy::interpreter`] - `PATH`, `HOME`, `TMPDIR`,
//! `LANG`, `LC_ALL` - plus the script's own `NAME=value` prefixes, minus the
//! names that choose which code runs (see above). A provider key, a token or a
//! proxy variable in the daemon's environment does not reach a command, because
//! the environment is cleared first and only the allowlist is copied back. The
//! working directory is the workspace root and is not a parameter: a `cwd`
//! argument would be a second path the containment check has to cover, and
//! there is no need for one.
//!
//! # Exit status, and what a caller reads
//!
//! A command that exits non-zero is not an error: it is a result with
//! `exit_code`. A command killed by a signal has `exit_code: null`. A command
//! that outlived its deadline has `timed_out: true` and whatever it wrote
//! before the group was signalled. `kernel.timeout` is reserved for the call
//! that never got to run at all.
//!
//! # A result is caller-visible and unredacted
//!
//! `proc.run`'s result repeats `argv`, and `proc.bash`'s repeats the whole
//! `script` and every step's argv, exactly as the caller wrote them. The
//! `proc.exec` resource the broker, its explanation and its audit line see is
//! the canonical program path with that same argv. No part of this path filters
//! an argument: a secret written into a command line is a secret in a result
//! and in an audit record. A credential belongs in the secret store, and a
//! value that must not be read back does not belong in an argument or a script.

use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use crate::replen_bridge::{
    Bridge, CapabilitySchema, DeclareError, NativeHandler, SchemaError, ValueKind,
};
use crate::replen_kernel::capability::{CallContext, Deferral, Determinism, JobBackend};
use crate::replen_kernel::process::kill_group;
use crate::replen_kernel::{Deadline, EnvPolicy};
use crate::replen_permissions::{Action, CommandResource, PermissionError, Request, Resource};
use crate::replen_shell::{
    Command as ShellCommand, Connector, Redirect, RedirectOp, Script, Step, shell_named,
};
use serde_json::{Value, json};

use crate::replen_tools::fs::{Budget, Containment, Refusal, Workspace};

/// How long a command may run when the caller names no bound.
pub const DEFAULT_TIMEOUT_MS: u64 = 60_000;

/// The longest deadline a caller may ask for.
///
/// Ten minutes is longer than any build this harness runs and shorter than a
/// session: a bound that a caller can raise without limit is not a bound, and a
/// command that needs more than this is a command the model should run through
/// a gate instead.
pub const MAX_TIMEOUT_MS: u64 = 600_000;

/// How many bytes of a stream a result keeps.
///
/// A compiler error is a few kilobytes; a build log is not. The cap is the
/// same order as [`RESULT_BUDGET_CHARS`](crate::replen_tools::fs::RESULT_BUDGET_CHARS), and a
/// stream that hits it says `truncated: true` rather than pretending the output
/// ended there.
pub const OUTPUT_CAP_BYTES: usize = 16 * 1024;

/// Split an argv into the program and its arguments.
/// Refuse shell text utilities that duplicate the REPL-Tools.
///
/// `proc.run` remains for programs the Python runtime cannot replace (build
/// tools, compilers, test runners), but reading, searching and listing the
/// workspace goes through the structured tools: `replen.fs.read`,
/// `replen.fs.list`, `ai.fs.read`, `ai.search.grep` and `ai.search.glob`.
/// The refusal follows the harness rule that shell execution is forbidden and
/// names the replacement so the caller can switch rather than retry.
fn repl_tool_replacement(program: &str) -> Option<&'static str> {
    let name = Path::new(program)
        .file_name()
        .and_then(std::ffi::OsStr::to_str)?;
    match name {
        "rg" | "grep" | "egrep" | "fgrep" | "ag" | "ack" => {
            Some("replen.fs / ai.search.grep for workspace search")
        }
        "sed" | "awk" | "cat" | "head" | "tail" | "less" | "more" | "nl" | "tac" | "wc" | "cut"
        | "sort" | "uniq" | "tr" => Some("replen.fs.read / ai.fs.read for file content"),
        "find" | "fd" | "ls" | "tree" => {
            Some("replen.fs.list / ai.search.glob for directory lookup")
        }
        _ => None,
    }
}

fn refuse_repl_tool_utility(program: &str) -> Result<(), Refusal> {
    let Some(replacement) = repl_tool_replacement(program) else {
        return Ok(());
    };
    Err(Refusal::denied(
        "proc.exec",
        program,
        &format!("`{program}` is a shell text utility; use REPL-Tools: {replacement}"),
    ))
}

fn split(argv: &[String]) -> Result<(&str, &[String]), Refusal> {
    match argv.split_first() {
        Some((program, rest)) if !program.is_empty() => Ok((program, rest)),
        Some(_) => Err(Refusal::argument(
            "argv",
            "the program is empty; name a program to run",
        )),
        None => Err(Refusal::argument(
            "argv",
            "it is empty; a call needs a program to run",
        )),
    }
}

/// What a child's descriptor is connected to.
enum Sink {
    /// `/dev/null`.
    Null,
    /// A file the caller's redirection named, already authorised.
    File(std::fs::File),
    /// A pipe this call created, so the write end can be duplicated for `2>&1`.
    Pipe(std::io::PipeWriter),
}

impl Sink {
    /// The [`Stdio`] for one descriptor, cloned when the sink is shared.
    fn stdio(&self) -> Result<Stdio, Refusal> {
        match self {
            Self::Null => Ok(Stdio::null()),
            Self::File(file) => file.try_clone().map(Stdio::from).map_err(|error| {
                Refusal::failed(
                    "the redirection target could not be opened",
                    json!({"detail": error.to_string()}),
                )
            }),
            Self::Pipe(writer) => writer.try_clone().map(Stdio::from).map_err(|error| {
                Refusal::failed(
                    "a pipe could not be duplicated",
                    json!({"detail": error.to_string()}),
                )
            }),
        }
    }
}

/// A program resolved for execution.
///
/// `path` is the canonical file: the one the broker is asked about and the one
/// the kernel executes, with no symlink left to follow. `name` is the path the
/// caller's word located before any link was followed, and it is the child's
/// `argv[0]`. The two are separate because `argv[0]` is not a lookup: a
/// multi-call binary dispatches on its own name, and Nix's coreutils is one
/// executable behind a link per applet - running it as `coreutils` starts
/// nothing. `name` decides no file; `path` does.
#[derive(Debug)]
struct Program {
    /// The canonical path that is authorised and executed.
    path: PathBuf,
    /// The located path the child sees as `argv[0]`.
    name: PathBuf,
}

/// What a child's three standard descriptors are connected to.
///
/// One value rather than three parameters, because they are one decision: a
/// stage's input, output and error are chosen together, and a spawn that was
/// handed two of them and forgot the third is not a shape worth allowing.
struct Streams {
    stdin: Stdio,
    stdout: Stdio,
    stderr: Stdio,
}

/// What one pipeline did.
struct Pipeline {
    codes: Vec<Option<i32>>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    timed_out: bool,
}

impl Pipeline {
    /// The exit status of the last stage, which is the pipeline's.
    fn status(&self) -> Option<i32> {
        self.codes.last().copied().flatten()
    }
}

/// The process group a deferred `proc.bash` job started, and the kill that
/// stops it.
///
/// The handler attaches this before the script starts, so a session end that
/// arrives while the script is still parsing or spawning is remembered: a group
/// registered after the cancel is killed on arrival. The kernel does not guess
/// the pid; this is the handle the handler registers through
/// `CallContext::job`.
#[derive(Debug, Default)]
pub struct ProcGroup {
    state: Mutex<GroupState>,
    registered: Condvar,
}

#[derive(Debug, Default)]
struct GroupState {
    group: Option<u32>,
    cancelled: bool,
}

impl ProcGroup {
    /// A group nobody has started yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Record the group the script started, and kill it if the cancel won.
    fn register(&self, group: u32) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.group = Some(group);
        if state.cancelled {
            let _ = kill_group(group);
        }
        drop(state);
        self.registered.notify_all();
    }

    /// Whether the job was cancelled.
    #[must_use]
    pub fn cancelled(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .cancelled
    }

    /// Wait until a group has been registered, bounded by `deadline`.
    ///
    /// Used by the test that proves the handler registers the group; a caller
    /// in the run path does not need it. `None` means no group started before
    /// the deadline.
    #[must_use]
    pub fn wait_registered(&self, deadline: Deadline) -> Option<u32> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        loop {
            if let Some(group) = state.group {
                return Some(group);
            }
            let remaining = deadline.remaining();
            if remaining.is_zero() {
                return None;
            }
            let (next, _) = self
                .registered
                .wait_timeout(state, remaining)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state = next;
        }
    }
}

impl JobBackend for ProcGroup {
    fn cancel(&self) {
        let group = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.cancelled = true;
            state.group
        };
        if let Some(group) = group {
            let _ = kill_group(group);
        }
        self.registered.notify_all();
    }

    fn describe(&self) -> String {
        "a proc.bash process group".to_owned()
    }
}

/// The live and closed `proc.bash` groups, keyed by the call id.
///
/// `closed` is what lets a cancel tell a job that has already returned from one
/// whose worker has not registered yet.
#[derive(Debug, Default)]
struct CancelState {
    groups: std::collections::BTreeMap<String, Arc<ProcGroup>>,
    /// Calls that have returned or been killed, so a later cell can tell a
    /// finished job from one that is still starting.
    closed: std::collections::BTreeSet<String>,
}

/// The live `proc.bash` groups, keyed by the call id the job was registered
/// under.
///
/// The registry in the kernel already owns each job's [`JobBackend`]. This map
/// is not a second job registry: it is the index a *later cell* needs, because
/// the cell names a call id and the kernel's registry is behind the bridge,
/// which does not expose a kill by id. The handler inserts the group before the
/// script starts and removes it when the call returns, so the only ids in the
/// map are jobs that can still be stopped. Cancelling is idempotent and a
/// lookup that misses is `false`, never a silent success.
#[derive(Debug)]
pub struct JobCancels {
    state: Mutex<CancelState>,
    /// Wakes a `proc.cancel` that arrived before its worker registered.
    changed: std::sync::Condvar,
}

impl Default for JobCancels {
    fn default() -> Self {
        Self {
            state: Mutex::new(CancelState::default()),
            changed: std::sync::Condvar::new(),
        }
    }
}

impl JobCancels {
    /// An empty map.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Remember the group one live job owns.
    pub fn register(&self, call: &str, group: Arc<ProcGroup>) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.closed.remove(call);
        state.groups.insert(call.to_owned(), group);
        drop(state);
        self.changed.notify_all();
    }

    /// Forget a job that has returned; its group is already reaped.
    pub fn forget(&self, call: &str) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.groups.remove(call);
        state.closed.insert(call.to_owned());
        drop(state);
        self.changed.notify_all();
    }

    /// Wait until `call` is live, closed or the deadline passes.
    ///
    /// A background call returns its id before its worker thread has run, so a
    /// later cell can name the id before the handler has registered the group.
    /// The kernel job is already registered; this map is not. Waiting on the
    /// condition is what keeps the kill from losing a scheduling race, and the
    /// `closed` set makes a job that already returned answer at once instead of
    /// waiting for the deadline. A call id that never existed waits out the
    /// deadline and answers `false`; the handler turns that into
    /// `tool.unknown`.
    #[must_use]
    pub fn wait_for(&self, call: &str, deadline: Deadline) -> bool {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        loop {
            if state.groups.contains_key(call) {
                return true;
            }
            if state.closed.contains(call) {
                return false;
            }
            let remaining = deadline.remaining();
            if remaining.is_zero() {
                return false;
            }
            let (next, _) = self
                .changed
                .wait_timeout(state, remaining)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state = next;
        }
    }

    /// Stop the job named by `call`, answering whether it was live.
    ///
    /// The group is removed first, so two kills for one id cannot both report
    /// that they stopped it: the second is `false`, and the job's own worker
    /// reports the one terminal state.
    pub fn cancel(&self, call: &str) -> bool {
        let group = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let group = state.groups.remove(call);
            state.closed.insert(call.to_owned());
            group
        };
        self.changed.notify_all();
        group.is_some_and(|group| {
            group.cancel();
            true
        })
    }

    /// How many live groups the map holds, for a test.
    #[must_use]
    pub fn len(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .groups
            .len()
    }

    /// Whether no group is live.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// One step's result record, with pipeline metadata and the step that ran it.
#[derive(Clone, Copy)]
enum StepStatus {
    Ran,
    Skipped,
}

fn step_record(
    step: &Step,
    parsed: &Script,
    resolved: &[Program],
    pipeline: Option<&Pipeline>,
    status: StepStatus,
) -> Value {
    let ran = matches!(status, StepStatus::Ran);
    let mut fields = serde_json::Map::new();
    fields.insert("connector".into(), json!(step.connector.as_str()));
    fields.insert("pipeline".into(), json!(step.stages.len() > 1));
    fields.insert("stage_count".into(), json!(step.stages.len()));
    fields.insert(
        "stage_connectors".into(),
        json!(vec!["|"; step.stages.len().saturating_sub(1)]),
    );
    fields.insert("ran".into(), json!(ran));
    if let Some(pipeline) = pipeline {
        fields.insert(
            "argv".into(),
            json!(
                step.stages
                    .iter()
                    .filter_map(|index| parsed.commands().get(*index))
                    .filter_map(ShellCommand::determined_argv)
                    .collect::<Vec<Vec<String>>>()
            ),
        );
        fields.insert(
            "resolved".into(),
            json!(
                step.stages
                    .iter()
                    .filter_map(|index| resolved.get(*index))
                    .map(|program| program.path.to_string_lossy().into_owned())
                    .collect::<Vec<String>>()
            ),
        );
        fields.insert("exit_code".into(), json!(pipeline.status()));
        fields.insert("timed_out".into(), json!(pipeline.timed_out));
        fields.insert("stdout".into(), json!(clip(&pipeline.stdout)));
        fields.insert("stderr".into(), json!(clip(&pipeline.stderr)));
    }
    Value::Object(fields)
}

#[derive(Clone, Copy)]
enum StagePosition {
    Middle,
    Last,
}

#[derive(Clone, Copy)]
enum RedirectAccess {
    Read,
    Write,
}

impl Workspace {
    /// Run `argv` to completion and report what it did.
    ///
    /// `argv[0]` is the program and the rest are its arguments, verbatim. There
    /// is no shell between the caller and the program: a `;`, a `|`, a `$(...)`
    /// or a `*` in an argument is a character in that argument, and the program
    /// decides what it means. A shell named here is run like any other program
    /// when the policy allows it - the no-shell rule is [`Workspace::bash`]'s,
    /// because that is the call whose contract says every command was checked.
    ///
    /// The program is resolved to its canonical absolute path once, and that
    /// path is both the resource the broker is asked about and the file that is
    /// executed. The child keeps the located path as `argv[0]`: it selects no
    /// file, and a multi-call binary dispatches on it.
    ///
    /// # Errors
    ///
    /// [`Refusal`] with `tool.invalid_argument` when `argv` is empty or its
    /// first word is empty; `path.invalid` when the program path climbs with
    /// `..` or an argument contains a NUL (`CommandResource::new` refuses
    /// both); `tool.failed` when the program cannot be located, canonicalized
    /// or started, or when a pipe cannot be created; and the `proc.exec`
    /// policy's refusal (`permission.*`) when the program is not allowed. A
    /// non-zero exit or a deadline that passes is a result, not a refusal.
    pub fn run(&self, argv: &[String], timeout: Duration) -> Result<Value, Refusal> {
        let (program, rest) = split(argv)?;
        refuse_repl_tool_utility(program)?;
        let resolved = self.resolve(program)?;
        self.authorize_command(Action::ProcExec, &resolved.path.to_string_lossy(), rest)?;
        let deadline = Deadline::after(timeout);

        let (out_reader, out_writer) = std::io::pipe().map_err(|error| {
            Refusal::failed(
                "a pipe could not be created",
                json!({"detail": error.to_string()}),
            )
        })?;
        let (err_reader, err_writer) = std::io::pipe().map_err(|error| {
            Refusal::failed(
                "a pipe could not be created",
                json!({"detail": error.to_string()}),
            )
        })?;
        let child = self.spawn_stage(
            &resolved,
            rest,
            &[],
            Streams {
                stdin: Stdio::null(),
                stdout: Stdio::from(out_writer),
                stderr: Stdio::from(err_writer),
            },
            None,
        )?;
        let group = child.id();
        let stdout_reader = std::thread::spawn(move || drain(out_reader));
        let stderr_reader = std::thread::spawn(move || drain(err_reader));
        let (codes, timed_out) = wait(vec![child], Some(group), deadline);
        let stdout = stdout_reader.join().unwrap_or_default();
        let stderr = stderr_reader.join().unwrap_or_default();

        Ok(json!({
            "argv": argv,
            "program": program,
            "resolved": resolved.path.to_string_lossy(),
            "exit_code": codes.first().copied().flatten(),
            "timed_out": timed_out,
            "stdout": clip(&stdout),
            "stderr": clip(&stderr),
        }))
    }

    /// Parse `script`, check every command and every redirect target, and run
    /// what the parser found.
    ///
    /// The parse is [`crate::replen_shell`]'s; this function does not look for a `;` or a
    /// `|` itself. A script with any hazard is refused before anything is
    /// authorised, so a sneaky segment is denied even when the segment before
    /// it is allowed.
    ///
    /// # Errors
    ///
    /// [`Refusal`] when the script carries a hazard or a word the parser
    /// cannot determine (`permission.denied`), when an assignment sets a
    /// reserved name (`permission.denied`) or is malformed
    /// (`tool.invalid_argument`), when a command's program word is empty
    /// (`tool.invalid_argument`), when a redirection is one the runner does
    /// not apply (`tool.invalid_argument`), when an argument word after the
    /// program contains a NUL (`path.invalid`, from `CommandResource::new`; a
    /// NUL in the program word itself fails resolution first and is
    /// `tool.failed`), when a program path climbs (`path.invalid`) or cannot
    /// be located or resolved (`tool.failed`), when a command, redirection
    /// target or path is refused by containment or the policy (`path.*`,
    /// `permission.*`), or when a pipe cannot be created or duplicated, a
    /// redirection target cannot be opened, or a program cannot be started
    /// (`tool.failed`). A step's non-zero exit or a deadline that passes is a
    /// result, not a refusal.
    pub fn bash(&self, script: &str, timeout: Duration) -> Result<Value, Refusal> {
        self.bash_with_group(script, timeout, None)
    }

    /// [`Workspace::bash`], with the process group registered as it starts.
    ///
    /// A deferred call passes its [`ProcGroup`], so the handler - which is the
    /// only thing that knows what this script started - hands the kernel a real
    /// teardown handle. A cancel that arrives before the first stage spawns is
    /// remembered by the group, and the group is killed as soon as it exists;
    /// a cancel during a later step ends the script rather than letting it
    /// continue with the next one.
    ///
    /// # Errors
    ///
    /// The same refusals as [`Workspace::bash`], plus `tool.cancelled` when the
    /// job was cancelled: the process group was killed, so there is no exit
    /// status to report as a result.
    pub fn bash_with_group(
        &self,
        script: &str,
        timeout: Duration,
        group: Option<&ProcGroup>,
    ) -> Result<Value, Refusal> {
        self.bash_with_job(script, timeout, group, None, None)
    }

    /// [`Workspace::bash_with_group`], for a deferred job with a run budget and
    /// progress to report.
    ///
    /// `budget` is the run's remaining wall clock, supplied by the host that
    /// started the job. The earlier of it and the call's own timeout bounds the
    /// script, and a budget that fires is `tool.cancelled` with
    /// `details.reason = "budget"`, not a timed-out success: an over-budget job
    /// is stopped with a typed code.
    ///
    /// `job` is the deferred call itself. Each completed step's lines are handed
    /// to [`Job::progress`](crate::replen_kernel::capability::Job::progress), which updates
    /// the operator's view and never starts a turn. A synchronous call passes
    /// `None` and reports nothing.
    ///
    /// # Errors
    ///
    /// The same refusals as [`Workspace::bash_with_group`], plus `tool.cancelled`
    /// when the group was killed or the run's budget expired.
    pub fn bash_with_job(
        &self,
        script: &str,
        timeout: Duration,
        group: Option<&ProcGroup>,
        budget: Option<Deadline>,
        job: Option<&Arc<crate::replen_kernel::capability::Job>>,
    ) -> Result<Value, Refusal> {
        let parsed = Script::parse(script);
        let resolved = self.check_script(&parsed)?;
        let script_deadline = Deadline::after(timeout);
        let (deadline, budget_bound) = match budget {
            Some(budget) if budget.remaining() < script_deadline.remaining() => (budget, true),
            _ => (script_deadline, false),
        };

        let mut budget = Budget::new();
        let mut reported: Vec<Value> = Vec::new();
        let mut dropped = 0usize;
        let mut last: Option<i32> = None;
        let mut timed_out = false;
        let mut ran = 0usize;
        for step in parsed.steps() {
            let should_run = match step.connector {
                Connector::Always => true,
                Connector::And => last == Some(0),
                Connector::Or => last != Some(0),
            };
            if !should_run {
                dropped = record(
                    &mut budget,
                    &mut reported,
                    dropped,
                    step_record(step, &parsed, &resolved, None, StepStatus::Skipped),
                );
                continue;
            }
            let pipeline = self.run_pipeline(&parsed, &step.stages, &resolved, deadline, group)?;
            if let Some(job) = job {
                report_lines(job, &pipeline.stdout);
                report_lines(job, &pipeline.stderr);
            }
            if budget_bound && deadline.expired() {
                return Err(Refusal::cancelled(
                    "the deferred call passed the run's wall-clock budget; its process group was killed",
                    json!({"script": script, "reason": "budget"}),
                ));
            }
            if group.is_some_and(ProcGroup::cancelled) {
                return Err(Refusal::cancelled(
                    "the deferred call was cancelled; its process group was killed",
                    json!({"script": script, "reason": "requested"}),
                ));
            }
            ran += 1;
            last = pipeline.status();
            timed_out |= pipeline.timed_out;
            dropped = record(
                &mut budget,
                &mut reported,
                dropped,
                step_record(step, &parsed, &resolved, Some(&pipeline), StepStatus::Ran),
            );
            if pipeline.timed_out {
                break;
            }
        }
        if budget_bound && deadline.expired() {
            return Err(Refusal::cancelled(
                "the deferred call passed the run's wall-clock budget; its process group was killed",
                json!({"script": script, "reason": "budget"}),
            ));
        }
        if group.is_some_and(ProcGroup::cancelled) {
            return Err(Refusal::cancelled(
                "the deferred call was cancelled; its process group was killed",
                json!({"script": script, "reason": "requested"}),
            ));
        }

        Ok(json!({
            "script": script,
            "commands": parsed.commands().len(),
            "steps": parsed.steps().len(),
            "ran": ran,
            "exit_code": last,
            "timed_out": timed_out,
            "results": reported,
            "truncated": dropped > 0,
            "dropped": dropped,
        }))
    }

    /// Refuse a script the parser could not determine, then ask the broker
    /// about every command and every redirect target.
    ///
    /// Commands inside a command substitution are in [`Script::commands`] like
    /// any other, so they are checked here too. A substitution always makes its
    /// enclosing command undetermined, which means such a script is refused
    /// before this loop runs; checking them anyway is what makes the rule hold
    /// if that ever changes.
    ///
    /// The return value is one [`Program`] per command, by the same index as
    /// [`Script::commands`]. It is what [`Workspace::bash`] spawns. The path
    /// has no symlink left for a second resolution to follow; the only lookup
    /// between the check and the exec is the kernel's own of a canonical name,
    /// which the module documentation states as R2.8's window.
    fn check_script(&self, script: &Script) -> Result<Vec<Program>, Refusal> {
        if let Some(hazard) = script.first_hazard() {
            return Err(Refusal::denied(
                "proc.exec",
                "<script>",
                &format!(
                    "the shell parser cannot determine what this script runs: {}",
                    hazard.reason()
                ),
            ));
        }
        let mut resolved_commands = Vec::with_capacity(script.commands().len());
        for command in script.commands() {
            let argv = command.determined_argv().ok_or_else(|| {
                Refusal::denied(
                    "proc.exec",
                    command.text(),
                    "a word in this command is not determined",
                )
            })?;
            let (program, rest) = split(&argv)?;
            refuse_repl_tool_utility(program)?;
            // Before anything is authorised: an assignment that chooses the
            // program would make the authorisation a statement about a name.
            assignments(command)?;
            let resolved = self.resolve(program)?;
            Self::refuse_a_shell(&resolved, rest, command)?;
            self.authorize_command(Action::ProcExec, &resolved.path.to_string_lossy(), rest)?;
            resolved_commands.push(resolved);
        }
        // Every program is resolved now, so a write target can be compared with
        // all of them rather than only with the command it belongs to: a later
        // stage is as much a program the script runs as the one holding the
        // redirect, and truncating it before it starts is the same defect.
        for command in script.commands() {
            for redirect in command.redirects() {
                self.check_redirect(redirect, &resolved_commands)?;
            }
        }
        Ok(resolved_commands)
    }

    /// Authorise one redirection's target, and refuse a redirection the runner
    /// would not apply.
    ///
    /// `>` and `>>` are a write and `<` is a read, and both go through
    /// [`Workspace::authorize`], so a target outside the workspace is refused
    /// with `path.outside_workspace` and one the policy denies is refused with
    /// the rule that denied it.
    ///
    /// The shapes are checked against what [`Workspace::run_pipeline`] applies,
    /// and not against what the parser can produce. `1>&2` and `0<&2` are
    /// duplications the parser understands and the runner drops, so authorising
    /// them would be the check and the syscall disagreeing a second time: the
    /// call would be told the stream went to stderr and it would go to stdout.
    /// They are refused here, by name, before anything runs.
    ///
    /// A write redirect onto a program the script runs is refused too:
    /// `prog > prog` truncates the file the harness is about to execute, and
    /// the exec then fails with `ETXTBSY` because this call still holds the
    /// redirect descriptor open. The test is the file's identity - canonical
    /// path first, then device and inode - because a hardlink is a second name
    /// for the same file and `fs::canonicalize` does not collapse it; a
    /// path-only test allowed `prog > alias` and truncated the program through
    /// the alias. That is a second holder beside the concurrent child H8.14
    /// records, and it is avoidable: every program is resolved before any
    /// redirect is opened, so this refusal happens first and the file keeps its
    /// bytes. A read of a program is harmless and stays allowed.
    ///
    /// The comparison is against **every** program the script runs, not only
    /// the command holding the redirect. A later stage is a program the script
    /// starts, and `./p1 > ./p2-alias; ./p2` truncates `p2` through the alias
    /// before the second stage's exec, which then fails on a zero-length
    /// program. Comparing only the command's own file allowed that cross-stage
    /// shape; the check and the syscall have to agree about what the script
    /// runs.
    fn check_redirect(&self, redirect: &Redirect, programs: &[Program]) -> Result<(), Refusal> {
        if !matches!(redirect.descriptor(), 0..=2) {
            return Err(Refusal::argument(
                "script",
                &format!(
                    "a redirection of descriptor {} is not modelled; only 0, 1 and 2 are",
                    redirect.descriptor()
                ),
            ));
        }
        match (redirect.descriptor(), redirect.operator) {
            (2, RedirectOp::Dup) if redirect.target.value() == Some("1") => return Ok(()),
            (0, RedirectOp::Read) | (1 | 2, RedirectOp::Write | RedirectOp::Append) => {}
            _ => return Err(unapplied(redirect)),
        }
        let Some(target) = redirect.target.value() else {
            return Err(Refusal::denied(
                "proc.exec",
                redirect.target.raw(),
                "the redirection target is not determined, so it cannot be checked",
            ));
        };
        let action = if redirect.operator.writes() {
            Action::FsWrite
        } else {
            Action::FsRead
        };
        // Compare before asking the broker: a write this call refuses should
        // not appear as an allowed request in an explanation or an audit line.
        if redirect.operator.writes()
            && let Containment::Yes { path } = self.containment(target)
            && let Some(program) = programs
                .iter()
                .find(|program| same_file(path.absolute(), &program.path))
        {
            return Err(Refusal::denied(
                Action::FsWrite.as_str(),
                target,
                &format!(
                    "the redirection target is a program this script runs ({}); \
                     opening it for writing would modify the file before the exec - \
                     `>` truncates it and `>>` appends to it - and the exec would \
                     then fail with ETXTBSY because this call still holds the \
                     redirect descriptor. Write the output somewhere else",
                    program.path.display()
                ),
            ));
        }
        self.authorize(action, target)?;
        Ok(())
    }

    /// Run one pipeline of an already checked script.
    ///
    /// `resolved` holds the [`Program`] [`Workspace::check_script`] authorised,
    /// by command index. Nothing here resolves a name again: the file that was
    /// authorised is the file that starts.
    fn run_pipeline(
        &self,
        script: &Script,
        stages: &[usize],
        resolved: &[Program],
        deadline: Deadline,
        control: Option<&ProcGroup>,
    ) -> Result<Pipeline, Refusal> {
        let mut children: Vec<Child> = Vec::new();
        let mut next_stdin: Option<std::io::PipeReader> = None;
        let mut last_stdout: Option<std::io::PipeReader> = None;
        let mut stderr_readers: Vec<std::io::PipeReader> = Vec::new();
        let mut group: Option<u32> = None;
        let total = stages.len();

        for (position, index) in stages.iter().enumerate() {
            let command = script.commands().get(*index).ok_or_else(|| {
                Refusal::failed("a step named a command that does not exist", json!({}))
            })?;
            let program = resolved.get(*index).ok_or_else(|| {
                Refusal::failed("a step named a command that was not checked", json!({}))
            })?;
            let argv = command.determined_argv().ok_or_else(|| {
                Refusal::denied("proc.exec", command.text(), "a word is not determined")
            })?;
            let (_, rest) = split(&argv)?;
            let stage = if position + 1 == total {
                StagePosition::Last
            } else {
                StagePosition::Middle
            };
            let streams = self.stage_streams(
                command,
                &mut next_stdin,
                &mut last_stdout,
                &mut stderr_readers,
                stage,
            )?;
            let env = assignments(command)?;
            let child = self.spawn_stage(program, rest, &env, streams, group)?;
            if group.is_none() {
                group = Some(child.id());
            }
            children.push(child);
        }
        // The group is the handler's to register. The kernel never derives a
        // pgid from a child it did not start.
        if let (Some(control), Some(group)) = (control, group) {
            control.register(group);
        }

        let stdout_reader = last_stdout.map(|reader| std::thread::spawn(move || drain(reader)));
        let stderr_readers: Vec<_> = stderr_readers
            .into_iter()
            .map(|reader| std::thread::spawn(move || drain(reader)))
            .collect();
        let (codes, timed_out) = wait(children, group, deadline);
        let stdout = stdout_reader
            .and_then(|handle| handle.join().ok())
            .unwrap_or_default();
        let mut stderr = Vec::new();
        for handle in stderr_readers {
            if let Ok(bytes) = handle.join() {
                stderr.extend_from_slice(&bytes);
            }
        }
        Ok(Pipeline {
            codes,
            stdout,
            stderr,
            timed_out,
        })
    }

    /// The three descriptors one stage starts with, after its redirections.
    ///
    /// `next_stdin` is the previous stage's output and is taken; `last_stdout`
    /// and `stderr_readers` receive the pipes this call creates, so the caller
    /// keeps the read ends for the drain threads.
    fn stage_streams(
        &self,
        command: &ShellCommand,
        next_stdin: &mut Option<std::io::PipeReader>,
        last_stdout: &mut Option<std::io::PipeReader>,
        stderr_readers: &mut Vec<std::io::PipeReader>,
        position: StagePosition,
    ) -> Result<Streams, Refusal> {
        let last = matches!(position, StagePosition::Last);
        let mut stdin = next_stdin.take().map_or_else(Stdio::null, Stdio::from);
        let mut stdout_sink = Sink::Null;
        let mut stderr_sink = Sink::Null;
        let mut merged = false;
        for redirect in command.redirects() {
            match (redirect.descriptor(), redirect.operator) {
                (0, RedirectOp::Read) => {
                    stdin = Stdio::from(self.open_redirect(redirect, RedirectAccess::Read)?);
                }
                (1, RedirectOp::Write | RedirectOp::Append) => {
                    stdout_sink = Sink::File(self.open_redirect(redirect, RedirectAccess::Write)?);
                }
                (2, RedirectOp::Write | RedirectOp::Append) => {
                    stderr_sink = Sink::File(self.open_redirect(redirect, RedirectAccess::Write)?);
                }
                (2, RedirectOp::Dup) => merged = true,
                _ => {}
            }
        }
        if matches!(stdout_sink, Sink::Null) {
            let (reader, writer) = std::io::pipe().map_err(|error| {
                Refusal::failed(
                    "a pipe could not be created",
                    json!({"detail": error.to_string()}),
                )
            })?;
            stdout_sink = Sink::Pipe(writer);
            if last {
                *last_stdout = Some(reader);
            } else {
                *next_stdin = Some(reader);
            }
        }
        if merged {
            // `2>&1`: the same pipe, so the two streams interleave in the
            // kernel rather than in a string this module builds.
            stderr_sink = match &stdout_sink {
                Sink::Pipe(writer) => Sink::Pipe(writer.try_clone().map_err(|error| {
                    Refusal::failed(
                        "a pipe could not be duplicated",
                        json!({"detail": error.to_string()}),
                    )
                })?),
                Sink::File(file) => Sink::File(file.try_clone().map_err(|error| {
                    Refusal::failed(
                        "the redirection target could not be opened",
                        json!({"detail": error.to_string()}),
                    )
                })?),
                Sink::Null => Sink::Null,
            };
        }
        if !merged && matches!(stderr_sink, Sink::Null) {
            let (reader, writer) = std::io::pipe().map_err(|error| {
                Refusal::failed(
                    "a pipe could not be created",
                    json!({"detail": error.to_string()}),
                )
            })?;
            stderr_sink = Sink::Pipe(writer);
            stderr_readers.push(reader);
        }
        Ok(Streams {
            stdin,
            stdout: stdout_sink.stdio()?,
            stderr: stderr_sink.stdio()?,
        })
    }

    /// Open an already authorised redirection target.
    fn open_redirect(
        &self,
        redirect: &Redirect,
        access: RedirectAccess,
    ) -> Result<std::fs::File, Refusal> {
        let write = matches!(access, RedirectAccess::Write);
        let target = redirect.target.value().ok_or_else(|| {
            Refusal::denied(
                "proc.exec",
                redirect.target.raw(),
                "the redirection target is not determined",
            )
        })?;
        let resolved = self.authorize(
            if write {
                Action::FsWrite
            } else {
                Action::FsRead
            },
            target,
        )?;
        let path = resolved.absolute();
        let mut options = std::fs::OpenOptions::new();
        let handle = if write {
            if redirect.operator == RedirectOp::Append {
                options.append(true).create(true).open(path)
            } else {
                options.write(true).create(true).truncate(true).open(path)
            }
        } else {
            options.read(true).open(path)
        };
        handle.map_err(|error| {
            Refusal::failed(
                format!("{target} could not be opened: {}", error.kind()),
                json!({"resource": target, "kind": format!("{:?}", error.kind())}),
            )
        })
    }

    /// The one place a process is started.
    ///
    /// `program.path` is the canonical path [`Workspace::resolve`] returned,
    /// which has already been authorised - never a name for the kernel to
    /// resolve again, and never a symlink. `program.name` is set as `argv[0]`:
    /// it is the located path before any link was followed, so a multi-call
    /// binary still knows which applet it is (Nix's coreutils is one executable
    /// behind a link per applet, and its own name is the dispatch). `argv[0]`
    /// decides no file; the canonical path does. The environment is cleared and
    /// rebuilt from [`EnvPolicy::interpreter`] plus `env`, the working directory
    /// is the workspace root, and `group` is the process group the child joins -
    /// `None` makes it the leader of a new group whose id is its own pid.
    ///
    /// The kernel still resolves the canonical path once more at `execve`,
    /// because a program is started by path, and the workspace lint forbids the
    /// direct system call that would hand over an open descriptor instead. A
    /// rename or a mount that replaces a component of the canonical path
    /// between the check and this call is the residual window, and it is R2.8's;
    /// the module documentation states it beside the group and wrapper limits.
    fn spawn_stage(
        &self,
        program: &Program,
        args: &[String],
        env: &[(String, String)],
        streams: Streams,
        group: Option<u32>,
    ) -> Result<Child, Refusal> {
        let mut command = Command::new(&program.path);
        command.arg0(&program.name);
        command.args(args);
        command.current_dir(self.root());
        EnvPolicy::interpreter().apply(&mut command);
        for (name, value) in env {
            command.env(name, value);
        }
        command
            .stdin(streams.stdin)
            .stdout(streams.stdout)
            .stderr(streams.stderr);
        match group {
            Some(group) => {
                command.process_group(i32::try_from(group).unwrap_or(0));
            }
            None => {
                command.process_group(0);
            }
        }
        command.spawn().map_err(|error| {
            Refusal::failed(
                format!(
                    "{} could not be started: {}",
                    program.path.display(),
                    error.kind()
                ),
                json!({
                    "program": program.path.display().to_string(),
                    "kind": format!("{:?}", error.kind()),
                }),
            )
        })
    }

    /// The canonical path `program` names, resolved once, with the located
    /// name the child keeps as `argv[0]`.
    ///
    /// A program with a slash is a path: absolute as written, or relative to the
    /// workspace root, which is the directory the child starts in. A program
    /// without one is looked up in the `PATH` the child will actually see -
    /// [`EnvPolicy::interpreter`]'s, because an assignment may not set `PATH` -
    /// and a relative `PATH` entry is joined to the workspace root, which is
    /// what an empty entry means.
    ///
    /// [`Program::path`] is canonical, and that is the point: every symlink is
    /// followed, by `std::fs::canonicalize`, including one in a directory
    /// component, so that path has no link for the kernel to re-read. It is what
    /// the broker is asked about and what [`Workspace::spawn_stage`] executes; a
    /// rule names the file, not the spelling that reached it (`/bin/echo` is
    /// `/usr/bin/echo` on a merged-`/usr` system). [`Program::name`] is the
    /// located path before the links were followed, and it is only `argv[0]`:
    /// a multi-call binary dispatches on its own name, and replacing that name
    /// with the canonical one would stop Nix's `sleep` (a link to `coreutils`)
    /// from starting anything. `.` components and repeated separators are
    /// removed before the question, because they name the same directory. `..`
    /// is refused rather than resolved, because with a symlink in front of it it
    /// does not name the parent and a request that climbs is either a bug or an
    /// attempt at one; refusing it before the canonicalisation also keeps the
    /// refusal the one [`CommandResource`](crate::replen_permissions::CommandResource)
    /// has always given.
    ///
    /// The window this does not close is stated in [`Workspace::spawn_stage`]:
    /// a rename or a mount that replaces a component of the canonical path
    /// before `execve`. It is R2.8's boundary.
    fn resolve(&self, program: &str) -> Result<Program, Refusal> {
        let path = Path::new(program);
        let located = if path.is_absolute() {
            path.to_path_buf()
        } else if program.contains('/') {
            self.root().join(path)
        } else {
            let search = std::env::var_os("PATH").unwrap_or_default();
            let mut found = None;
            for entry in std::env::split_paths(&search) {
                let directory = if entry.is_absolute() {
                    entry
                } else {
                    self.root().join(entry)
                };
                let candidate = directory.join(program);
                if is_executable(&candidate) {
                    found = Some(candidate);
                    break;
                }
            }
            found.ok_or_else(|| {
                Refusal::failed(
                    format!("{program} could not be started: NotFound"),
                    json!({"program": program, "kind": "NotFound"}),
                )
            })?
        };
        let name = lexically(&located);
        if name
            .components()
            .any(|component| matches!(component, std::path::Component::ParentDir))
        {
            return Err(Refusal::from_permission(&PermissionError::ParentEscape {
                path: program.to_owned(),
            }));
        }
        let path = std::fs::canonicalize(&name).map_err(|error| {
            let kind = error.kind();
            Refusal::failed(
                format!("{program} could not be started: {kind:?}"),
                json!({"program": program, "kind": format!("{kind:?}")}),
            )
        })?;
        Ok(Program { path, name })
    }

    /// Refuse a command whose program is a shell, however it was reached.
    ///
    /// The parser asks the same question of the word it read
    /// ([`shell_named`]); this asks it of the file that will start and the
    /// **located** name the child gets as `argv[0]` - the name a multi-call
    /// binary dispatches on. `program.path` is the canonical path
    /// [`Workspace::resolve`] returned - the path the broker is asked about and
    /// the path the kernel executes - so `/usr/bin/rbash` arrives here as the
    /// `bash` it links to and no second resolution happens between this question
    /// and the spawn. `program.name` is the located path before the links were
    /// followed, with `.` components and a trailing separator removed; its last
    /// component is what `argv[0]` says, so a multi-call binary reads the applet
    /// the kernel will read rather than a spelling that does not survive
    /// resolution.
    ///
    /// The refusal precedes the policy on purpose: a shell is refused whatever a
    /// rule says, because a grant for it would be a grant for every command its
    /// script contains, and the policy never saw those.
    ///
    /// The command's line and column are in the message. This is the one refusal
    /// the parser does not produce - a shell whose word is not absolute is placed
    /// by the executor, which knows the working directory and `PATH` - so the
    /// position the parser would have given is supplied here from the command.
    fn refuse_a_shell(
        program: &Program,
        args: &[String],
        command: &ShellCommand,
    ) -> Result<(), Refusal> {
        let located = program.name.to_string_lossy();
        let arguments: Vec<&str> = args.iter().map(String::as_str).collect();
        let Some(shell) = shell_named(&located, Some(&program.path), &arguments) else {
            return Ok(());
        };
        Err(Refusal::denied(
            "proc.exec",
            &program.path.to_string_lossy(),
            &format!(
                "line {}, column {}: `{}` is a shell (`{located}` runs `{shell}`), and a \
                 shell's commands (`-c`, a script file, standard input) are a script this \
                 parser has not read; write the commands in this script instead, where each \
                 one is checked",
                command.line(),
                command.column(),
                clip(command.text().as_bytes())
            ),
        ))
    }

    /// Ask the broker about a command, and return the resource it approved.
    ///
    /// The resource is the program and its argv, and a rule matches on the
    /// program alone (`docs/permissions.md`): a pattern over argv is a pattern
    /// nobody can review.
    pub(crate) fn authorize_command(
        &self,
        action: Action,
        program: &str,
        args: &[String],
    ) -> Result<CommandResource, Refusal> {
        let command = CommandResource::new(program, args)
            .map_err(|error| Refusal::from_permission(&error))?;
        let resource = Resource::Command(command.clone());
        let request =
            Request::new(action, resource).map_err(|error| Refusal::from_permission(&error))?;
        self.settle(&request, action, &command.to_string())?;
        Ok(command)
    }
}

/// The assignment names a command may not set.
///
/// A `NAME=value` prefix is copied into the child's environment, and some names
/// decide *which code runs*: the loader (`LD_*`, `DYLD_*`), the resolver
/// (`PATH`, `IFS`), a shell's startup file (`BASH_ENV`, `ENV`), the character
/// and message catalogues (`GCONV_PATH`, `LOCPATH`, `NLSPATH`), the interpreter
/// module paths, and git's own indirections (`GIT_EXEC_PATH`, `GIT_SSH_COMMAND`
/// runs a program of the caller's choosing). A policy that allowed the name
/// `git` would otherwise be answered about `git` and watch the kernel run
/// something else, which is exactly the disagreement this module exists to
/// remove.
///
/// The list is a **sample, not a closure**. It names the variables the loaders
/// and resolvers of the programs this harness runs have been seen to read; a
/// program may read another variable tomorrow, and git runs programs named in
/// its own configuration with no assignment at all. It refuses a call's own
/// `NAME=value` prefixes; it is not a promise that an authorised program cannot
/// run another one. The module documentation says what authorising a program
/// does and does not mean.
const RESERVED_ASSIGNMENTS: [&str; 20] = [
    "PATH",
    "IFS",
    "ENV",
    "BASH_ENV",
    "SHELLOPTS",
    "BASHOPTS",
    "GCONV_PATH",
    "LOCPATH",
    "NLSPATH",
    "PYTHONPATH",
    "PYTHONHOME",
    "PYTHONSTARTUP",
    "PERL5LIB",
    "PERLLIB",
    "RUBYLIB",
    "NODE_PATH",
    "GIT_EXEC_PATH",
    "GIT_CONFIG_GLOBAL",
    "GIT_CONFIG_SYSTEM",
    "GIT_SSH_COMMAND",
];

/// Whether `name` is one of the variables that choose the code that runs.
fn is_reserved_assignment(name: &str) -> bool {
    name.starts_with("LD_") || name.starts_with("DYLD_") || RESERVED_ASSIGNMENTS.contains(&name)
}

/// The `NAME=value` pairs a command's assignments set.
///
/// A reserved name is refused here rather than filtered out, because a call that
/// silently dropped it would run a program under an environment the caller did
/// not ask for. [`Workspace::check_script`] calls this before it authorises
/// anything, so the refusal precedes the first process.
fn assignments(command: &ShellCommand) -> Result<Vec<(String, String)>, Refusal> {
    let mut env = Vec::new();
    for assignment in command.assignments() {
        let Some(text) = assignment.value() else {
            return Err(Refusal::denied(
                "proc.exec",
                assignment.raw(),
                "an assignment's value is not determined",
            ));
        };
        let Some((name, value)) = text.split_once('=') else {
            return Err(Refusal::argument(
                "script",
                &format!("`{}` is not an assignment", assignment.raw()),
            ));
        };
        if is_reserved_assignment(name) {
            return Err(Refusal::denied(
                "proc.exec",
                assignment.raw(),
                &format!(
                    "`{name}` decides which program or library runs, so an assignment \
                     to it would let a checked name execute a different file"
                ),
            ));
        }
        env.push((name.to_owned(), value.to_owned()));
    }
    Ok(env)
}

/// A redirection the parser understood and the runner does not apply.
fn unapplied(redirect: &Redirect) -> Refusal {
    Refusal::argument(
        "script",
        &format!(
            "`{}{}{}` is a redirection this runner does not apply, so it would be \
             authorised and then dropped; `> f`, `>> f`, `< f`, `2> f`, `2>> f` and \
             `2>&1` are the ones it does",
            redirect.descriptor(),
            redirect.operator.as_str(),
            redirect.target.raw()
        ),
    )
}

/// Whether `path` is a file the kernel would run.
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

/// `path` with the components that name the same file removed.
///
/// `.` and repeated separators are the same directory in every case, including
/// in front of a symlink, so dropping them changes no file that runs. `..` is
/// deliberately kept: with a symlink in the path it is not the parent any more,
/// and collapsing it here would make the authorised path and the executed file
/// disagree. [`CommandResource`] refuses a `..` for the same reason.
fn lexically(path: &Path) -> PathBuf {
    path.components().collect()
}

/// Whether `target` and `program` are the same file, by name or by identity.
///
/// A hardlink has its own canonical path: `fs::canonicalize` follows links in
/// components and the final symlink, but a hardlink is a second directory entry
/// for the same inode and is not collapsed. Comparing paths alone would allow
/// `prog > alias`, where `alias` is a hardlink to `prog`: the redirect would
/// truncate the program and the exec would then fail with `ETXTBSY`. The device
/// and inode are the file's identity, and both paths exist when this is asked -
/// the program was resolved, and `target` was proven contained - so the
/// identity check closes the alias without refusing a target that does not
/// exist yet.
fn same_file(target: &Path, program: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    if target == program {
        return true;
    }
    match (std::fs::metadata(target), std::fs::metadata(program)) {
        (Ok(target), Ok(program)) => target.dev() == program.dev() && target.ino() == program.ino(),
        _ => false,
    }
}

/// Wait for every child, or signal the group when the deadline passes.
///
/// The wait is a channel fed by a thread that reaps, so the deadline is a real
/// condition rather than a poll. A wait that runs out signals `-pgid`, which is
/// what reaches a grandchild, and then waits again for its direct children to
/// be reaped: the call returns once the group has been **signalled** and its
/// direct children reaped. The signal reaches a grandchild asynchronously, so a
/// grandchild may still be running for a moment after the return; the witness
/// polls a bounded grace rather than asserting death on the instant the direct
/// child is reaped.
fn wait(children: Vec<Child>, group: Option<u32>, deadline: Deadline) -> (Vec<Option<i32>>, bool) {
    let (done, statuses) = mpsc::channel();
    let handle = std::thread::spawn(move || {
        let mut codes = Vec::with_capacity(children.len());
        for mut child in children {
            codes.push(child.wait().ok().and_then(|status| status.code()));
        }
        let _ = done.send(codes);
    });
    let (codes, timed_out) = statuses.recv_timeout(deadline.remaining()).map_or_else(
        |_| {
            if let Some(group) = group {
                let _ = kill_group(group);
            }
            (statuses.recv().unwrap_or_default(), true)
        },
        |codes| (codes, false),
    );
    let _ = handle.join();
    (codes, timed_out)
}

/// Read a pipe to the end, keeping at most [`OUTPUT_CAP_BYTES`].
///
/// The read continues past the cap, because a reader that stops makes the
/// writer block: a program whose output nobody keeps still has to be allowed to
/// finish.
fn drain(mut reader: std::io::PipeReader) -> Vec<u8> {
    let mut kept = Vec::new();
    let mut buffer = [0u8; 8192];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => {
                if kept.len() < OUTPUT_CAP_BYTES {
                    let room = OUTPUT_CAP_BYTES - kept.len();
                    let take = read.min(room);
                    kept.extend_from_slice(&buffer[..take]);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    kept
}

/// A stream as text, with the cap made visible.
fn clip(bytes: &[u8]) -> String {
    let mut text = String::from_utf8_lossy(bytes).into_owned();
    if bytes.len() >= OUTPUT_CAP_BYTES {
        text.push_str("\n... (truncated)");
    }
    text
}

/// Record one step's result if the budget admits it.
fn record(budget: &mut Budget, reported: &mut Vec<Value>, dropped: usize, entry: Value) -> usize {
    if budget.admit(&entry) {
        reported.push(entry);
        dropped
    } else {
        dropped + 1
    }
}

/// The most characters one progress line carries.
///
/// A progress line is for an operator's row, not a result: a build's longest
/// line is a few hundred characters, and a line that fills the frame would be a
/// result delivered as progress. The cut is explicit in the text.
pub const PROGRESS_LINE_CHARS: usize = 512;

/// Report one step's complete output lines as job progress.
///
/// A line after the job's terminal state is dropped by the job itself. Empty
/// lines are skipped: a blank line is not a fact an operator needs, and a
/// command that prints one would otherwise spend a wake on nothing.
fn report_lines(job: &Arc<crate::replen_kernel::capability::Job>, bytes: &[u8]) {
    let text = String::from_utf8_lossy(bytes);
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        job.progress(clip_line(line));
    }
}

/// A progress line, bounded in characters with a visible cut.
fn clip_line(line: &str) -> String {
    if line.chars().count() <= PROGRESS_LINE_CHARS {
        return line.to_owned();
    }
    let mut clipped: String = line.chars().take(PROGRESS_LINE_CHARS).collect();
    clipped.push_str("... (cut)");
    clipped
}

/// The timeout a call asked for, in the shape a [`Deadline`] takes.
pub(crate) fn timeout_of(arguments: &Value) -> Result<Duration, Refusal> {
    let millis = match crate::replen_tools::fs::integer(arguments, "timeout_ms")? {
        None => DEFAULT_TIMEOUT_MS,
        Some(value) => u64::try_from(value)
            .map_err(|_| Refusal::argument("timeout_ms", "it must not be negative"))?,
    };
    if millis == 0 {
        return Err(Refusal::argument(
            "timeout_ms",
            "zero is not a deadline; a command with no bound is one that can hang a turn",
        ));
    }
    if millis > MAX_TIMEOUT_MS {
        return Err(Refusal::argument(
            "timeout_ms",
            &format!("{millis} ms is past the {MAX_TIMEOUT_MS} ms cap"),
        ));
    }
    Ok(Duration::from_millis(millis))
}

/// The hand-written prompt for the `ai.proc` namespace.
const MODULE_PROMPT: &str = r#"### ai.proc
Namespace: ai.proc
Available tools: proc.run, proc.bash, proc.cancel

Purpose:
  Run one program with explicit argv, optionally through the checked script parser; report exit, streams and timeout.

When to use / when not to use:
  Use proc.run for one program and argv. A shell named in argv (for example ["/bin/bash", "scripts/gates.sh"]) is a program like any other: it runs only when the policy grants that canonical path and argv, and its contents are not parsed by this harness. Use proc.bash to parse and check a supported shell pipeline/script before execution. proc.cancel stops a live background job.

How to use:
  proc.run(argv=["/bin/echo", "hi"]) returns {argv, program, resolved, exit_code, timed_out, stdout, stderr}; background=True returns a job handle: wait() later or proc.cancel(job="call-1"). proc.bash(script="cargo test | tail -n 20") parses and authorizes each command. Non-zero exit is a result; signal sets exit_code null.

Good practices:
- Use explicit argv with proc.run; timeout_ms defaults 60000, max 600000; defer long runs with background=True.
- Check exit_code, timed_out, stdout and stderr.
- Prefer proc.bash for pipelines, conditionals and redirects so every command is checked before it runs.

Bad practices:
- Do not pass "ls -l" as one argv entry; use ["ls", "-l"].
- Do not rely on shell syntax inside proc.run argv unless you explicitly grant and intend a shell.
- Do not put secrets in argv: results and audit repeat them.

Limits and refusals:
  timeout_ms < 1 or > 600000 and empty argv are tool.invalid_argument. Streams keep 16 KiB, marked truncated. Runs in workspace root, allowlisted env, no cwd argument. Policy checks canonical path + argv (bare names match nothing); unreleased ask permission.ask_timeout; denial permission.denied; path refusals: path.outside_workspace, path.invalid. proc.bash refuses shell interpreters and unsupported syntax with replen.policy.shell_forbidden. Missing/unstartable programs: tool.failed. timeout/cancel signal the process group; a child leaving it (setsid, daemon) survives. Cancelled jobs settle tool.cancelled; unknown/finished jobs tool.unknown."#;

/// Every `proc` capability.
///
/// # Errors
///
/// [`SchemaError`] when either capability's name or parameter declaration is
/// not a shape the bridge accepts: see [`run_schema`] and [`bash_schema`].
pub fn schemas() -> Result<Vec<CapabilitySchema>, SchemaError> {
    Ok(vec![run_schema()?, bash_schema()?, cancel_schema()?])
}

/// `proc.run`: a program and an argv.
///
/// # Errors
///
/// [`SchemaError`] when the capability name is not `namespace.member`, or when
/// a parameter is not a Python identifier, is declared twice, or puts a
/// required parameter after an optional one.
pub fn run_schema() -> Result<CapabilitySchema, SchemaError> {
    Ok(CapabilitySchema::new(
        "proc.run",
        Determinism::Nondeterministic,
        "Run a program to completion with an argv, and report its exit status and output.",
    )?
    .described(
        "`argv` is a list: the program first, then its arguments, each one argument. \
         There is no shell between the caller and the program, so a `;`, a `|`, a \
         `$(...)`, a `*` or a `$HOME` in an argument is a character in that \
         argument - `[\"ls\", \";\", \"rm\", \"-rf\", \"/\"]` runs `ls` with four \
         arguments and deletes nothing. A command line with a pipe, a redirect or \
         a substitution is `proc.bash`, which parses it. A shell named in `argv[0]` \
         is a program like any other: it runs, and `proc.bash` is the call that \
         refuses one.\n\
         \n\
         `argv[0]` is resolved once to its canonical absolute path, and that path \
         is what the policy is asked about and what runs; the result's `resolved` \
         is it. The child still sees the located path as its own `argv[0]`, \
         because a multi-call binary dispatches on that name or on its first \
         argument. A grant for a multi-call binary is therefore a grant for every \
         applet it carries, including a shell applet: this call runs \
         `[\"hush\", \"-c\", ...]` or `[\"busybox\", \"hush\", \"-c\", ...]` when \
         the file is allowed. The applet refusal belongs to `proc.bash`. A program \
         without a slash is looked up in `PATH`.\n\
         \n\
         The program and its argv are checked against `proc.exec` before anything \
         starts; the default is `ask`, and a capability cannot wait for a human, so \
         a call the policy has not released is refused.\n\
         \n\
         The result is `{argv, program, resolved, exit_code, timed_out, stdout, \
         stderr}`. A non-zero exit is a result, not an error; `exit_code` is null \
         when the process was killed by a signal; `timed_out` is true when the \
         deadline passed and the process group was signalled, and the output is \
         what it wrote before that. At most 16 KiB of each stream is kept. The \
         result is caller-visible and unredacted: `argv` appears as written, and \
         the `proc.exec` resource in the policy explanation and the audit line \
         holds the same argv. A secret does not belong in an argument.\n\
         \n\
         The command runs in the workspace root with an allowlisted environment, \
         and `argv[0]` is resolved before the policy is asked, so the path checked \
         is the path executed.\n\
         \n\
         A process that stays in the call's group is ended with it: the deadline \
         signals the whole group, which reaches a grandchild. A child that leaves \
         the group - `setsid`, a daemon that detaches, a service manager - is not \
         reached by that signal and outlives the call; `timed_out` does not promise \
         otherwise. The guarantee that nothing survives the turn is the sandbox's, \
         not this call's, and a process group is teardown rather than containment.",
    )
    .deferring(Deferral::Optional)
    .cancellable()
    .parameter(
        "argv",
        ValueKind::Array,
        "The program and its arguments, each a separate string.",
    )?
    .optional_parameter(
        "timeout_ms",
        ValueKind::Integer,
        "How long it may run; 60000 by default, at most 600000.",
    )?
    .returns(
        "dict",
        "The exit status, the two streams and whether the deadline passed.",
    ))
}

/// `proc.bash`: a script, parsed and checked before it runs.
///
/// # Errors
///
/// [`SchemaError`] when the capability name is not `namespace.member`, or when
/// a parameter is not a Python identifier, is declared twice, or puts a
/// required parameter after an optional one.
pub fn bash_schema() -> Result<CapabilitySchema, SchemaError> {
    Ok(CapabilitySchema::new(
        "proc.bash",
        Determinism::Nondeterministic,
        "Parse a shell script, check every command and redirect target, then run it.",
    )?
    .described(
        "The script is parsed with the bash grammar, and every simple command in it \
         is checked against `proc.exec` and every redirect target against `fs.write` \
         or `fs.read`. The harness then runs exactly the commands the parser found - \
         it does not hand the string to a shell - so the commands that were checked \
         are the commands that run. Each program is resolved once to its canonical \
         absolute path, and that path is both what is authorised and what starts; \
         the child keeps the located path as `argv[0]` for multi-call binaries.\n\
         \n\
         Supported: simple commands, `|` pipelines, `&&`, `||`, `;`, newlines, \
         `>`, `>>`, `<`, `2>`, `2>>`, `2>&1`, and `NAME=value` prefixes. A stage of \
         a pipeline may carry its own redirection, and it applies to that stage, \
         which is what bash does: `/bin/echo hi | /bin/cat > out.txt` writes what \
         `cat` read. A redirection the runner does not apply - `1>&2`, a \
         duplication onto anything but `2>&1` - is refused rather than checked and \
         then dropped, so a stream never goes somewhere other than where the check \
         said it would. `<>` does not parse as bash in this grammar and is refused \
         as unparseable. An assignment may not set a name that chooses which program \
         or library loads (`PATH`, `LD_*`, `BASH_ENV`, the interpreter module \
         paths): that would let a checked name execute a different file. A write \
         redirect whose canonical target is a program the script runs is refused: \
         it would truncate or overwrite the file the harness is about to execute, \
         and the exec would then fail with ETXTBSY because this call holds the \
         redirect descriptor. Every program is compared, not only the command \
         that owns the redirect, so a later stage cannot be truncated by an \
         earlier one.\n\
         \n\
         Everything else is refused by name, because a script this tool cannot \
         determine is a script it will not guess at: a variable or glob expansion, a \
         command substitution, a heredoc, a background job, a loop, a conditional, a \
         function, a subshell, a shell, `exec`, `command`, `eval` and `source`. A \
         program whose located or resolved name is a shell is refused whatever its \
         argv: `-c` is a command string, a non-flag argument is a script file, and \
         no argument, `-s` or a redirect is standard input, and the spellings a \
         shell reads are not a list this parser can close. The name is resolved \
         first, so `rbash` is refused as `/usr/bin/rbash -> bash`; a multi-call \
         binary's shell applet is refused in both spellings, `busybox hush` and a \
         file named `hush`, because the kernel dispatches on `argv[0]`. The \
         dispatch is followed through every stacked prefix: `busybox_main` shifts \
         one argument and dispatches again, so `busybox busybox hush` and \
         `busybox.static busybox hush` are refused as `hush`. A copy or \
         a hardlink of a shell under an unrelated name is invisible to a name \
         check, and so is a shell whose name is not on the short list (`nu`, \
         `elvish`, `xonsh`, `osh`): the list is a sample, not a closure. That is \
         the wrapper class `docs/permissions.md` documents, and the sandbox is its \
         boundary. Each refusal names the line and the reason.\n\
         \n\
         The program is checked against `proc.exec` as the canonical absolute path \
         it resolves to, with its argv; a rule naming a bare `rustfmt` or `git` \
         matches nothing.\n\
         \n\
         The result is `{script, commands, steps, ran, exit_code, timed_out, results, \
         truncated, dropped}`. `results` carries one entry per step that ran or was \
         skipped, with its `connector` (the step connector joining it to the previous \
         step), `pipeline`, `stage_count`, `stage_connectors` (`|` between stages), \
         `argv` and `resolved` (one entry per stage), exit status and output; \
         `truncated` is true when the frame budget could not hold them all, and \
         `dropped` counts what was left out. The result is caller-visible and \
         unredacted: `script` and every argv appear as written, and the `proc.exec` \
         resource in the policy explanation and the audit line holds the same argv. \
         A secret does not belong in a script or an argument. As with `proc.run`, a \
         process that stays in the call's group is ended at the deadline, and one \
         that leaves the group is not.\n\
         \n\
         A build or a suite may be deferred: pass `background=True` and the call \
         returns a job immediately, then `wait()` on the handle in a later cell. \
         The job runs the same parsed script; the cell is free while it does.",
    )
    .deferring(Deferral::Optional)
    .cancellable()
    .parameter(
        "script",
        ValueKind::String,
        "The script to parse, check and run.",
    )?
    .optional_parameter(
        "timeout_ms",
        ValueKind::Integer,
        "How long the whole script may run; 60000 by default, at most 600000.",
    )?
    .returns(
        "dict",
        "The step results, the final exit status and whether the deadline passed.",
    ))
}

/// `proc.cancel`: stop one deferred `proc` job by the call id it returned.
///
/// # Errors
///
/// [`SchemaError`] when the capability name is not `namespace.member`, or when
/// a parameter is not a Python identifier, is declared twice, or puts a
/// required parameter after an optional one.
pub fn cancel_schema() -> Result<CapabilitySchema, SchemaError> {
    Ok(CapabilitySchema::new(
        "proc.cancel",
        Determinism::Nondeterministic,
        "Stop one deferred proc job by the call id it returned.",
    )?
    .described(
        "`job` is the id a `background=True` call returned, `call-<n>`. The job's \
         process group is signalled and removed from the live index; the job then \
         settles at `tool.cancelled`, which is the terminal event `on_cancel` \
         classifies. Cancelling a job that already finished is `tool.unknown`, not \
         a second event: a job has one terminal state. This is the cell's kill path; \
         the operator's `session.cancel` reaches the same terminal state through \
         the run's teardown.\n\
         \n\
         The call returns `{job, cancelled}`. The process group dies with the job, \
         and a child that left the group is not reached, exactly as with the \
         call's own deadline.",
    )
    .parameter(
        "job",
        ValueKind::String,
        "The call id a deferred proc call returned.",
    )?
    .returns("dict", "The job id and whether it was live."))
}

/// Declare every `proc` capability on `bridge`, answered by `workspace`.
///
/// # Errors
///
/// [`DeclareError::Schema`] when a schema is not a capability declaration or a
/// capability has a schema and no handler, and [`DeclareError::Descriptor`]
/// when the bridge already holds a capability with the same name.
pub fn declare(bridge: &mut Bridge, workspace: &Workspace) -> Result<(), DeclareError> {
    for schema in schemas()? {
        let name = schema.name.clone();
        let handler = handler(&name, workspace.clone()).ok_or_else(|| {
            DeclareError::Schema(SchemaError::Parameter {
                name: name.clone(),
                reason: "has a schema and no handler".to_owned(),
            })
        })?;
        bridge.declare(schema, handler)?;
    }
    bridge.declare_namespace_prompt("proc", MODULE_PROMPT)?;
    Ok(())
}

/// The handler that answers one capability name.
fn handler(name: &str, workspace: Workspace) -> Option<NativeHandler> {
    let refuse = |refusal: Refusal| refusal.envelope();
    Some(match name {
        "proc.run" => Box::new(move |arguments: &Value, context: &CallContext| {
            if context.expired() {
                return Err(refuse(Refusal::timeout("proc.run")));
            }
            let argv = arguments
                .get("argv")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .ok_or_else(|| refuse(Refusal::argument("argv", "it must be a list")))?;
            let mut words = Vec::with_capacity(argv.len());
            for word in argv {
                words.push(word.as_str().map(str::to_owned).ok_or_else(|| {
                    refuse(Refusal::argument("argv", "every entry must be a string"))
                })?);
            }
            let timeout = timeout_of(arguments).map_err(refuse)?;
            workspace.run(&words, timeout).map_err(refuse)
        }),
        "proc.bash" => Box::new(move |arguments: &Value, context: &CallContext| {
            if context.expired() {
                return Err(refuse(Refusal::timeout("proc.bash")));
            }
            let script = crate::replen_tools::fs::text(arguments, "script").map_err(refuse)?;
            let timeout = timeout_of(arguments).map_err(refuse)?;
            // The job is the handler's: register the group before the script
            // starts, so a session end during the parse or the spawn still
            // stops the process. A synchronous call has no job and no handle.
            // A deferred call is also entered in the workspace's cancel index
            // under its call id, which is the id a later cell names.
            let cancels = workspace.cancels();
            let control = context.job().map(|job| {
                let control = Arc::new(ProcGroup::new());
                job.attach_backend(control.clone());
                cancels.register(job.call().as_str(), Arc::clone(&control));
                control
            });
            let result = workspace.bash_with_job(
                script,
                timeout,
                control.as_deref(),
                context.budget(),
                context.job(),
            );
            if let Some(job) = context.job() {
                cancels.forget(job.call().as_str());
            }
            result.map_err(refuse)
        }),
        "proc.cancel" => Box::new(move |arguments: &Value, context: &CallContext| {
            if context.expired() {
                return Err(refuse(Refusal::timeout("proc.cancel")));
            }
            let job = crate::replen_tools::fs::text(arguments, "job").map_err(refuse)?;
            // The background call returns before its worker thread runs, so a
            // later cell can ask to kill the job while the handler is still
            // starting. The kernel job is already registered; this map is not.
            // Wait for the worker's registration (or for the job to close),
            // bounded by one second, instead of answering `unknown` for a
            // scheduling race.
            let cancels = workspace.cancels();
            if !cancels.wait_for(job, Deadline::after(Duration::from_secs(1))) {
                return Err(refuse(Refusal::unknown_job(job)));
            }
            if cancels.cancel(job) {
                Ok(json!({"job": job, "cancelled": true}))
            } else {
                Err(refuse(Refusal::unknown_job(job)))
            }
        }),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::os::unix::fs::PermissionsExt;

    use crate::replen_permissions::{Decision, Pattern, Policy, Rule, Scope};
    use crate::replen_testkit::TempDir;

    type TestResult = Result<(), Box<dyn std::error::Error>>;
    type TestWorkspace = Result<Workspace, Box<dyn std::error::Error>>;

    /// A workspace that may run programs and write files, so a test is about
    /// the process and not about the policy.
    pub(super) fn workspace(dir: &TempDir) -> TestWorkspace {
        workspace_at(dir.path())
    }

    /// [`workspace`] from a bare root, for a helper that installs a fixture.
    fn workspace_at(root: &Path) -> TestWorkspace {
        let policy = Policy::build(
            Scope::Workspace,
            vec![
                Rule::new(
                    Action::ProcExec,
                    Pattern::any(),
                    Decision::Allow,
                    Scope::Workspace,
                ),
                Rule::new(
                    Action::FsWrite,
                    Pattern::any(),
                    Decision::Allow,
                    Scope::Workspace,
                ),
            ],
        )?;
        Ok(Workspace::open(root)?.with_policy(policy))
    }

    /// A workspace whose policy denies every program.
    fn closed(dir: &TempDir) -> TestWorkspace {
        let policy = Policy::build(
            Scope::Workspace,
            vec![Rule::new(
                Action::ProcExec,
                Pattern::any(),
                Decision::Deny,
                Scope::Workspace,
            )],
        )?;
        Ok(Workspace::open(dir.path())?.with_policy(policy))
    }

    fn argv(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| (*word).to_owned()).collect()
    }

    /// The canonical form of a path, which is the resource a `proc.exec` rule
    /// names: `/bin` is a link to `/usr/bin` on a merged-`/usr` system, and the
    /// file the kernel runs is the one the broker is asked about.
    fn canonical(path: impl AsRef<Path>) -> Result<String, Box<dyn std::error::Error>> {
        Ok(std::fs::canonicalize(path)?.display().to_string())
    }

    /// Install `contents` at `path` as an executable, through the shared
    /// helper.
    ///
    /// A destination this process holds open for writing is ETXTBSY at exec
    /// while another test's forked child is between `fork` and `exec`, which is
    /// H8.14's class. `std::fs::write` and `std::fs::copy` both leave that
    /// window in this multi-threaded suite, and 3 of 40 parallel evidence runs
    /// failed on exactly these fixtures. [`crate::replen_testkit::executable::install`]
    /// writes the bytes to a non-executable `.source` and has `/bin/cp` create
    /// the destination as a child that is reaped before anything runs it, so
    /// this process never holds a writer on the file at all. This helper used
    /// to be a local copy of that pattern that drove `cp` through
    /// [`Workspace::run`]; the mechanism lives in `replen-testkit` once now.
    fn install(path: &Path, contents: &str) -> TestResult {
        let directory = path
            .parent()
            .ok_or_else(|| format!("the fixture {} has no parent directory", path.display()))?;
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| format!("the fixture {} has no file name", path.display()))?;
        crate::replen_testkit::executable::install(directory, name, contents)?;
        Ok(())
    }

    /// A stand-in for a multi-call binary: it dispatches on the name it was
    /// invoked as and, while that name begins `busybox`, on the next argument's
    /// basename, so a file named `hush` reaches the `hush` applet with no `hush`
    /// program in existence. The prefix is what `libbb/appletlib.c` tests and
    /// what `shell_named` must model: a copy named `busybox.static` and a
    /// hardlink named `busybox-hush` are the multiplexer, not ordinary names.
    /// The loop is `busybox_main`'s shift-and-dispatch again: `busybox busybox
    /// hush` reaches hush through two steps, and a one-level stand-in would exit
    /// 127 on the spelling a one-level check also missed. The applets that are
    /// shells run `/bin/sh` with the rest, so a check that lets one through
    /// writes the canary the script carries. It models no non-shell applet that
    /// execs: `nice` and the other wrapper applets are the documented wrapper
    /// class, and a spelling that needs one exits 127 here rather than running.
    const STAND_IN: &str = r#"#!/bin/sh
name=${0##*/}
while :; do
  case "$name" in
    busybox*)
      [ "$#" -gt 0 ] || exit 127
      name=${1##*/}
      shift
      ;;
    *) break ;;
  esac
done
case "$name" in
  hush|msh|ash|sh) exec /bin/sh "$@" ;;
esac
exit 127
"#;

    /// Install the stand-in as `busybox` in `root` and return its path.
    ///
    /// Installed through [`install`], not written here: this file is executed
    /// by every multi-call witness, and a write descriptor in this process is
    /// the ETXTBSY window the parallel evidence run found.
    fn multicall(root: &Path) -> Result<PathBuf, Box<dyn std::error::Error>> {
        let path = root.join("busybox");
        install(&path, STAND_IN)?;
        Ok(path)
    }

    #[test]
    fn proc_run_passes_a_shell_string_as_one_argument() -> TestResult {
        let dir = TempDir::new("proc-argv")?;
        let workspace = workspace(&dir)?;
        let canary = dir.join("canary.txt");
        std::fs::write(&canary, b"still here")?;

        // A caller that passes what looks like a command line gets one argument,
        // and the shell that would have run it does not exist.
        let hostile = format!("ls; rm -rf {}", dir.path().display());
        let result = workspace.run(&argv(&["/bin/echo", &hostile]), Duration::from_secs(10))?;
        assert_eq!(result["exit_code"], 0);
        let stdout = result["stdout"].as_str().ok_or("stdout must be text")?;
        assert_eq!(stdout.trim_end(), hostile);
        assert!(canary.exists(), "nothing may have run the second command");
        assert_eq!(std::fs::read(&canary)?, b"still here");
        Ok(())
    }

    #[test]
    fn proc_run_runs_a_shell_the_caller_names() -> TestResult {
        let dir = TempDir::new("proc-run-shell")?;
        let workspace = workspace(&dir)?;
        // The module documentation says the no-shell rule belongs to
        // `proc.bash`: `run` executes the argv it is given, and a shell named
        // there is a program. Pin that, so a later reading of the rule cannot
        // change the documented contract without this test going red.
        let bash = canonical("/bin/bash")?;
        let result = workspace.run(
            &[bash, "-c".to_owned(), "echo from-a-named-shell".to_owned()],
            Duration::from_secs(10),
        )?;
        assert_eq!(result["exit_code"], 0);
        assert_eq!(result["stdout"], "from-a-named-shell\n");
        Ok(())
    }

    #[test]
    fn proc_run_keeps_the_located_name_as_argv0() -> TestResult {
        let dir = TempDir::new("proc-argv0")?;
        let workspace = workspace(&dir)?;
        // The canonical path is what runs; the located name is what the child
        // sees as `argv[0]`. They have to differ here, because a multi-call
        // binary dispatches on its own name: Nix's coreutils is one executable
        // behind a link per applet, and running the canonical `coreutils` starts
        // nothing. `bash` is the portable program that reports its own `$0`.
        let alias = dir.join("aliased-bash");
        std::os::unix::fs::symlink("/bin/bash", &alias)?;
        let result = workspace.run(
            &[
                alias.display().to_string(),
                "-c".to_owned(),
                "echo $0".to_owned(),
            ],
            Duration::from_secs(10),
        )?;
        assert_eq!(result["exit_code"], 0);
        assert_eq!(result["resolved"], canonical("/bin/bash")?);
        let expected = format!("{}\n", alias.display());
        assert_eq!(
            result["stdout"].as_str(),
            Some(expected.as_str()),
            "the child must see the located name, not the canonical path"
        );
        Ok(())
    }

    #[test]
    fn proc_run_does_not_treat_a_command_line_as_a_program() -> TestResult {
        let dir = TempDir::new("proc-program")?;
        let workspace = workspace(&dir)?;
        let canary = dir.join("canary.txt");
        std::fs::write(&canary, b"still here")?;

        // A whole command line where a program belongs is a program name that
        // does not exist. There is no shell to split it, so the refusal is a
        // spawn failure rather than an execution.
        let refusal = workspace
            .run(
                &[format!("ls; rm -rf {}", dir.path().display())],
                Duration::from_secs(10),
            )
            .err()
            .ok_or("a command line is not a program")?;
        assert_eq!(refusal.code().as_str(), "tool.failed");
        assert!(canary.exists(), "nothing may have run");
        Ok(())
    }

    #[test]
    fn proc_run_can_be_deferred() -> TestResult {
        let schema = run_schema()?;
        assert_eq!(schema.deferral, Deferral::Optional);
        assert!(schema.cancellable);
        Ok(())
    }

    #[test]
    fn proc_run_reports_a_non_zero_exit_as_a_result() -> TestResult {
        let dir = TempDir::new("proc-exit")?;
        let workspace = workspace(&dir)?;
        let result = workspace.run(&argv(&["/bin/false"]), Duration::from_secs(10))?;
        assert_eq!(result["exit_code"], 1);
        assert_eq!(result["timed_out"], false);
        Ok(())
    }

    #[test]
    fn proc_run_captures_stderr() -> TestResult {
        let dir = TempDir::new("proc-stderr")?;
        let workspace = workspace(&dir)?;
        let result = workspace.run(
            &argv(&[
                "/usr/bin/python3",
                "-c",
                "import sys; sys.stderr.write('boom'); sys.exit(1)",
            ]),
            Duration::from_secs(10),
        )?;
        assert_ne!(result["exit_code"], 0);
        let stderr = result["stderr"].as_str().ok_or("stderr must be text")?;
        assert!(!stderr.is_empty(), "the failure must be reported");
        Ok(())
    }

    #[test]
    fn proc_run_refuses_a_program_the_policy_does_not_allow() -> TestResult {
        let dir = TempDir::new("proc-denied")?;
        let workspace = closed(&dir)?;
        let refusal = workspace
            .run(&argv(&["/bin/echo", "hi"]), Duration::from_secs(10))
            .err()
            .ok_or("the closed profile denies proc.exec")?;
        assert_eq!(refusal.code().as_str(), "permission.denied");
        Ok(())
    }

    #[test]
    fn proc_run_refuses_an_empty_argv() -> TestResult {
        let dir = TempDir::new("proc-empty")?;
        let workspace = workspace(&dir)?;
        let refusal = workspace
            .run(&[], Duration::from_secs(10))
            .err()
            .ok_or("an empty argv is not a command")?;
        assert_eq!(refusal.code().as_str(), "tool.invalid_argument");
        Ok(())
    }

    #[test]
    fn proc_run_kills_the_group_at_the_deadline() -> TestResult {
        let dir = TempDir::new("proc-timeout")?;
        let workspace = workspace(&dir)?;
        let result = workspace.run(&argv(&["/bin/sleep", "30"]), Duration::from_millis(150))?;
        assert_eq!(result["timed_out"], true);
        assert_eq!(result["exit_code"], Value::Null);
        Ok(())
    }

    /// The state letter of a live process, or `None` when `/proc` no longer has
    /// it.
    ///
    /// `/proc/<pid>/stat` is `pid (comm) state ...`, and `comm` is the only
    /// field that can hold a space, so the parse starts after its closing
    /// parenthesis rather than splitting the line.
    fn process_state(pid: &str) -> Option<char> {
        let stat =
            std::fs::read_to_string(std::path::Path::new("/proc").join(pid).join("stat")).ok()?;
        let after = stat.rsplit_once(')')?.1;
        after.split_whitespace().next()?.chars().next()
    }

    /// Whether `pid` has stopped using the CPU: gone, or reaped and a zombie.
    fn process_is_dead(pid: &str) -> bool {
        matches!(process_state(pid), None | Some('Z' | 'X'))
    }

    /// The state `pid` ends in, polling `/proc` for at most `grace`.
    ///
    /// A group signal is delivered asynchronously. The call returns once the
    /// group has been *signalled* and its direct children reaped, not once
    /// every member has left `/proc`, so a grandchild can be observed in `R`
    /// for a few milliseconds after `run` returns. Polling a bounded grace
    /// separates "killed" from "missed"; a fixed sleep would be either long
    /// enough every time and slow, or short enough and flaky.
    fn await_death(pid: &str, grace: Duration) -> Option<char> {
        let deadline = std::time::Instant::now() + grace;
        loop {
            if process_is_dead(pid) || std::time::Instant::now() >= deadline {
                return process_state(pid);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn proc_run_kills_a_grandchild_at_the_deadline() -> TestResult {
        let dir = TempDir::new("proc-group")?;
        let workspace = workspace(&dir)?;
        // A child that starts a grandchild and waits for it: killing the child
        // would leave the grandchild running, which is exactly what the group
        // is for.
        let script = "/bin/sleep 30 & echo $! > grandchild.pid; wait";
        let started = std::time::Instant::now();
        let result = workspace.run(
            &argv(&["/bin/bash", "-c", script]),
            Duration::from_millis(200),
        )?;
        let elapsed = started.elapsed();
        assert_eq!(result["timed_out"], true);
        // The grandchild would finish on its own after 30 s. A call that
        // returns in a fraction of that and finds it dead is a call that killed
        // it; a call that returns at 30 s is a call that waited for it, and the
        // second assertion is what tells the two apart - a grandchild that
        // finished is also absent from `/proc`.
        assert!(
            elapsed < Duration::from_secs(5),
            "the call returned after {elapsed:?}, which is the grandchild's own \
             lifetime and not the deadline"
        );
        let pid = std::fs::read_to_string(dir.join("grandchild.pid"))?;
        let pid = pid.trim().to_owned();
        // The group signal is asynchronous: the direct child was reaped, but
        // the grandchild may not have left `/proc` yet. Poll a bounded grace
        // before calling a run that delivered the signal a failure.
        let state = await_death(&pid, Duration::from_secs(1));
        assert!(
            matches!(state, None | Some('Z' | 'X')),
            "the grandchild {pid} is still {state:?}, not dead, {elapsed:?} after the deadline"
        );
        Ok(())
    }

    #[test]
    fn proc_run_does_not_reach_a_child_that_leaves_the_group() -> TestResult {
        let dir = TempDir::new("proc-setsid")?;
        let workspace = workspace(&dir)?;
        // `setsid` puts the grandchild in a group of its own, so `killpg` on the
        // call's group cannot reach it. This is the limit `proc.run`'s
        // description states, and this test is the witness: a documented limit
        // with a test is worth more than a claim that is false. The guarantee
        // that nothing survives the turn is the sandbox's (R2.8).
        let script = "/usr/bin/setsid /bin/sleep 30 >/dev/null 2>&1 </dev/null & \
                      echo $! > escaped.pid; wait";
        let started = std::time::Instant::now();
        let result = workspace.run(
            &argv(&["/bin/bash", "-c", script]),
            Duration::from_millis(300),
        )?;
        let elapsed = started.elapsed();
        assert_eq!(result["timed_out"], true);
        assert!(
            elapsed < Duration::from_secs(5),
            "the call waited {elapsed:?} for a process outside its group"
        );
        let pid = std::fs::read_to_string(dir.join("escaped.pid"))?;
        let pid = pid.trim().to_owned();
        let state = process_state(&pid);
        // Clean up before asserting, so a red assertion does not leave half a
        // minute of `sleep` behind. `setsid` made the process a group leader, so
        // its own pid is its group.
        if let Ok(group) = pid.parse::<u32>() {
            let _ = kill_group(group);
        }
        assert!(
            matches!(state, Some('S' | 'R' | 'D')),
            "the escaped child {pid} is {state:?}; the group signal was not \
             expected to reach it, so it must still have been running"
        );
        Ok(())
    }

    #[test]
    fn proc_bash_runs_a_pipeline() -> TestResult {
        let dir = TempDir::new("proc-pipeline")?;
        let workspace = workspace(&dir)?;
        let result =
            workspace.bash("/bin/echo hello | /bin/echo world", Duration::from_secs(10))?;
        assert_eq!(result["exit_code"], 0);
        let results = result["results"]
            .as_array()
            .ok_or("results must be a list")?;
        assert_eq!(results.len(), 1);
        let stdout = results[0]["stdout"].as_str().ok_or("stdout must be text")?;
        assert_eq!(stdout, "world\n");
        // Each stage reports the canonical path that was authorised and
        // started, which is the path a rule has to name; `/bin` is a link to
        // `/usr/bin`, so the reported path is not the spelling in the script.
        assert_eq!(
            results[0]["resolved"],
            json!([canonical("/bin/echo")?, canonical("/bin/echo")?])
        );
        Ok(())
    }

    #[test]
    fn proc_bash_checks_every_segment_and_runs_them() -> TestResult {
        let dir = TempDir::new("proc-segments")?;
        let workspace = workspace(&dir)?;
        let result = workspace.bash("/bin/echo one; /bin/echo two", Duration::from_secs(10))?;
        assert_eq!(result["commands"], 2);
        assert_eq!(result["steps"], 2);
        assert_eq!(result["ran"], 2);
        let results = result["results"]
            .as_array()
            .ok_or("results must be a list")?;
        assert_eq!(results[0]["stdout"], "one\n");
        assert_eq!(results[1]["stdout"], "two\n");
        Ok(())
    }

    #[test]
    fn proc_bash_denies_a_sneaky_segment() -> TestResult {
        let dir = TempDir::new("proc-sneaky")?;
        // Only `echo` is allowed and `rm` is denied by name, so the second
        // segment is the one that fails and the refusal names the rule. The
        // paths are canonical because that is the resource: `/bin` is a link to
        // `/usr/bin` here, so `/usr/bin/echo` is the file that runs.
        let echo = canonical("/bin/echo")?;
        let rm = canonical("/bin/rm")?;
        let policy = Policy::build(
            Scope::Workspace,
            vec![
                Rule::exact(Action::ProcExec, &echo, Decision::Allow, Scope::Workspace),
                Rule::exact(Action::ProcExec, &rm, Decision::Deny, Scope::Workspace),
                Rule::new(
                    Action::FsWrite,
                    Pattern::any(),
                    Decision::Allow,
                    Scope::Workspace,
                ),
            ],
        )?;
        let workspace = Workspace::open(dir.path())?.with_policy(policy);
        let refusal = workspace
            .bash(
                "/bin/echo ok > ran.txt; /bin/rm -rf /",
                Duration::from_secs(10),
            )
            .err()
            .ok_or("the second segment must be denied")?;
        assert_eq!(refusal.code().as_str(), "permission.denied");
        assert!(
            refusal.message().contains("rm"),
            "the refusal must name the segment that failed: {}",
            refusal.message()
        );
        // Every segment is checked before any segment runs, so a denied segment
        // later in the script cannot be preceded by an allowed one that acted.
        assert!(
            !dir.join("ran.txt").exists(),
            "the first segment must not have run"
        );
        Ok(())
    }

    #[test]
    fn proc_bash_checks_a_redirect_target() -> TestResult {
        let dir = TempDir::new("proc-redirect")?;
        let workspace = workspace(&dir)?;
        let result = workspace.bash("/bin/echo hi > out.txt", Duration::from_secs(10))?;
        assert_eq!(result["exit_code"], 0);
        assert_eq!(std::fs::read(dir.join("out.txt"))?, b"hi\n");
        Ok(())
    }

    #[test]
    fn proc_bash_denies_a_redirect_outside_the_workspace() -> TestResult {
        let dir = TempDir::new("proc-redirect-escape")?;
        let workspace = workspace(&dir)?;
        let refusal = workspace
            .bash(
                "/bin/echo hi > /tmp/opencode/r26-escaped.txt",
                Duration::from_secs(10),
            )
            .err()
            .ok_or("a redirect outside the workspace must be refused")?;
        assert_eq!(refusal.code().as_str(), "path.outside_workspace");
        Ok(())
    }

    #[test]
    fn proc_bash_denies_a_redirect_the_policy_denies() -> TestResult {
        let dir = TempDir::new("proc-redirect-denied")?;
        // `proc.exec` allowed, `fs.write` explicitly denied.
        let policy = Policy::build(
            Scope::Workspace,
            vec![
                Rule::new(
                    Action::ProcExec,
                    Pattern::any(),
                    Decision::Allow,
                    Scope::Workspace,
                ),
                Rule::new(
                    Action::FsWrite,
                    Pattern::any(),
                    Decision::Deny,
                    Scope::Workspace,
                ),
            ],
        )?;
        let workspace = Workspace::open(dir.path())?.with_policy(policy);
        let refusal = workspace
            .bash("/bin/echo hi > out.txt", Duration::from_secs(10))
            .err()
            .ok_or("the redirect target is a write the policy must allow")?;
        assert_eq!(refusal.code().as_str(), "permission.denied");
        assert!(
            !dir.join("out.txt").exists(),
            "nothing may have been written"
        );
        Ok(())
    }

    #[test]
    fn proc_bash_denies_a_substitution() -> TestResult {
        let dir = TempDir::new("proc-substitution")?;
        let workspace = workspace(&dir)?;
        let refusal = workspace
            .bash("/bin/echo $(/bin/rm -rf /)", Duration::from_secs(10))
            .err()
            .ok_or("a substitution is not determined, so it is refused")?;
        assert_eq!(refusal.code().as_str(), "permission.denied");
        assert!(refusal.message().contains("substitution"));
        Ok(())
    }

    #[test]
    fn proc_bash_denies_a_glob() -> TestResult {
        let dir = TempDir::new("proc-glob")?;
        let workspace = workspace(&dir)?;
        let refusal = workspace
            .bash("/bin/rm -rf *", Duration::from_secs(10))
            .err()
            .ok_or("a glob is not determined")?;
        assert_eq!(refusal.code().as_str(), "permission.denied");
        Ok(())
    }

    #[test]
    fn proc_bash_pins_the_two_codes_a_nul_word_gets() -> TestResult {
        let dir = TempDir::new("proc-nul-word")?;
        let workspace = workspace(&dir)?;

        // The old # Errors section said every NUL-bearing word was
        // `path.invalid`. The executor resolves the program word first, so a
        // NUL there fails resolution and is `tool.failed`; only a word after
        // the program reaches `CommandResource::new`, which refuses the NUL
        // as `path.invalid`. Both answers are pinned so a reordering of
        // `check_script` cannot move the boundary silently.
        for script in ["ec\0ho x", "./ec\0ho x"] {
            let refusal = workspace
                .bash(script, Duration::from_secs(10))
                .err()
                .ok_or_else(|| format!("{script:?} must be refused"))?;
            assert_eq!(refusal.code().as_str(), "tool.failed", "{script:?}");
            assert!(
                refusal.message().contains("could not be started"),
                "{script:?}: {}",
                refusal.message()
            );
        }

        // The same byte after the program is an argument, kept verbatim until
        // the command resource checks it: `path.invalid`, not `tool.failed`.
        let refusal = workspace
            .bash("/bin/echo a\0b", Duration::from_secs(10))
            .err()
            .ok_or("a NUL-bearing argument must be refused")?;
        assert_eq!(
            refusal.code().as_str(),
            "path.invalid",
            "{}",
            refusal.message()
        );
        Ok(())
    }

    #[test]
    fn proc_bash_denies_an_unparseable_script() -> TestResult {
        let dir = TempDir::new("proc-unparseable")?;
        let workspace = workspace(&dir)?;
        let refusal = workspace
            .bash("if true; then /bin/echo hi", Duration::from_secs(10))
            .err()
            .ok_or("an unparseable script is refused")?;
        assert_eq!(refusal.code().as_str(), "permission.denied");
        Ok(())
    }

    #[test]
    fn proc_bash_denies_bash_c() -> TestResult {
        let dir = TempDir::new("proc-nesting")?;
        let workspace = workspace(&dir)?;
        let refusal = workspace
            .bash("/bin/bash -c '/bin/rm -rf /'", Duration::from_secs(10))
            .err()
            .ok_or("bash -c is a second parser")?;
        assert_eq!(refusal.code().as_str(), "permission.denied");
        assert!(
            refusal.message().contains("(nesting)"),
            "{}",
            refusal.message()
        );
        Ok(())
    }

    #[test]
    fn proc_bash_denies_a_shell_fed_a_script_on_stdin() -> TestResult {
        let dir = TempDir::new("proc-shell-stdin")?;
        // The round-2 reproduction: the policy allows exactly the program files
        // (canonical, because `/bin` is a link to `/usr/bin` and the canonical
        // path is what the broker is asked about), which is what made the bug
        // visible. The parser used to call a shell with no non-flag argv
        // "determined", and the runner then fed it the file on stdin.
        let bash = canonical("/bin/bash")?;
        let echo = canonical("/bin/echo")?;
        let policy = Policy::build(
            Scope::Workspace,
            vec![
                Rule::exact(Action::ProcExec, &bash, Decision::Allow, Scope::Workspace),
                Rule::exact(Action::ProcExec, &echo, Decision::Allow, Scope::Workspace),
                Rule::new(
                    Action::FsRead,
                    Pattern::any(),
                    Decision::Allow,
                    Scope::Workspace,
                ),
                Rule::new(
                    Action::FsWrite,
                    Pattern::any(),
                    Decision::Allow,
                    Scope::Workspace,
                ),
            ],
        )?;
        let workspace = Workspace::open(dir.path())?.with_policy(policy);
        // The file the parser never read, and the file the piped script would
        // write. Neither may exist afterwards.
        std::fs::write(
            dir.join("run.sh"),
            b"/bin/echo RAN-FROM-STDIN > canary.txt\n",
        )?;
        for script in [
            "/bin/bash < run.sh",
            "/bin/bash -s < run.sh",
            "/bin/echo '/bin/echo PWNED > pwned-pipe.txt' | /bin/bash",
        ] {
            let refusal = workspace
                .bash(script, Duration::from_secs(10))
                .err()
                .ok_or_else(|| format!("{script} must be refused by name"))?;
            assert_eq!(refusal.code().as_str(), "permission.denied", "{script}");
            let message = refusal.message();
            assert!(message.contains("(nesting)"), "{script}: {message}");
            assert!(
                message.contains("bash"),
                "{script} must name the shell: {message}"
            );
            assert!(
                message.contains("write the commands in this script"),
                "{script} must name the alternative: {message}"
            );
        }
        assert!(
            !dir.join("canary.txt").exists(),
            "the script on stdin must not have run"
        );
        assert!(
            !dir.join("pwned-pipe.txt").exists(),
            "the piped script must not have run"
        );
        Ok(())
    }

    #[test]
    fn proc_bash_denies_a_shell_reached_by_a_link() -> TestResult {
        let dir = TempDir::new("proc-shell-link")?;
        // The link is inside the workspace and the script names it relative to
        // the workspace root, which the parser cannot place: `./rbash` is
        // resolved here. The executor's check is the one that has to catch it,
        // and this test fails if the check is only a list of names.
        std::os::unix::fs::symlink("/bin/bash", dir.join("rbash"))?;
        let workspace = workspace(&dir)?;
        let refusal = workspace
            .bash(
                "./rbash -c '/bin/echo PWNED > pwned.txt'",
                Duration::from_secs(10),
            )
            .err()
            .ok_or("a link to bash is a shell, whatever it is called")?;
        assert_eq!(refusal.code().as_str(), "permission.denied");
        let message = refusal.message();
        assert!(
            message.contains("is a shell"),
            "the refusal must say what it found: {message}"
        );
        assert!(
            message.contains("bash"),
            "the refusal must name the shell that runs: {message}"
        );
        assert!(
            message.contains("write the commands in this script"),
            "the refusal must name the alternative: {message}"
        );
        assert!(
            !dir.join("pwned.txt").exists(),
            "the linked shell must not have run its -c string"
        );

        // The control: a link to a program that is not a shell runs. A check
        // that refused every link would pass the case above and be useless.
        std::os::unix::fs::symlink("/bin/echo", dir.join("myshell"))?;
        let result = workspace.bash("./myshell hello", Duration::from_secs(10))?;
        assert_eq!(result["exit_code"], 0);
        assert_eq!(result["results"][0]["stdout"], "hello\n");
        Ok(())
    }

    #[test]
    fn proc_bash_runs_the_file_it_checked_after_a_flip() -> TestResult {
        let dir = TempDir::new("proc-flip")?;
        // The reviewer's reproduction, made deterministic. The check resolves
        // every command before any of them runs, so the first command is the
        // window: it re-points the link at a shell the broker was never asked
        // about (`bash`), and the second command is the one whose exec used to
        // follow the link a second time and run it.
        let probe = Workspace::open(dir.path())?;
        let root = probe.root().to_path_buf();
        let link = root.join("flip");
        let echo = canonical("/bin/echo")?;
        let bash = canonical("/bin/bash")?;
        std::os::unix::fs::symlink(&echo, &link)?;

        // The rule on the link is what a check of the lexical path needed to get
        // past; a check of the canonical path never asks about it, which is the
        // point. It stays so that a regression to the lexical path fails at the
        // exec instead of at authorisation, where the probe would prove nothing.
        let link_absolute = link.display().to_string();
        let ln = canonical("/bin/ln")?;
        let policy = Policy::build(
            Scope::Workspace,
            vec![
                Rule::exact(Action::ProcExec, &ln, Decision::Allow, Scope::Workspace),
                Rule::exact(Action::ProcExec, &echo, Decision::Allow, Scope::Workspace),
                Rule::exact(
                    Action::ProcExec,
                    &link_absolute,
                    Decision::Allow,
                    Scope::Workspace,
                ),
            ],
        )?;
        let workspace = Workspace::open(dir.path())?.with_policy(policy);
        // `-c` and its string are harmless arguments to `echo` and a command to
        // `bash`: if the exec follows the link after the flip, a shell runs the
        // string and writes the canary; if it runs the file the check saw, the
        // words are printed and nothing is written.
        let script = format!(
            "{ln} -sfn {bash} {link}; {link} -c 'echo PWNED > pwned.txt'",
            link = link.display()
        );
        let result = workspace.bash(&script, Duration::from_secs(10))?;
        assert_eq!(result["commands"], 2);
        assert_eq!(result["exit_code"], 0);
        let results = result["results"]
            .as_array()
            .ok_or("results must be a list")?;
        assert_eq!(
            results[1]["stdout"], "-c echo PWNED > pwned.txt\n",
            "the file the check saw must be the file that runs, not the link's new target"
        );
        assert_eq!(
            results[1]["resolved"][0].as_str(),
            Some(echo.as_str()),
            "the result must report the canonical path that ran"
        );
        assert!(
            !root.join("pwned.txt").exists(),
            "the link's new target was never checked and must not have run"
        );
        Ok(())
    }

    #[test]
    fn proc_bash_runs_a_copy_or_hardlink_of_a_shell() -> TestResult {
        let dir = TempDir::new("proc-shell-copy")?;
        let workspace = workspace(&dir)?;
        // The limit `docs/permissions.md` and `crate::replen_shell::program` document,
        // made a witness instead of a claim: a shell is recognised by its name
        // and by the name its path resolves to, and a copy has neither. The
        // bytes are bash's; the names are not shells' names, and the grant is
        // for the path.
        //
        // The copy is made by `cp`, not by `std::fs::copy`, on purpose: this
        // test suite spawns processes from other threads, and a destination
        // that this process still holds open for writing is ETXTBSY at exec
        // while a concurrent child is between `fork` and `exec`. `cp` owns the
        // write descriptor and is reaped before anything runs the copy, so the
        // window does not exist here at all.
        let bash = canonical("/bin/bash")?;
        let cp = canonical("/bin/cp")?;
        let copy = dir.join("not-a-shell");
        let copied = workspace.run(
            &[cp, bash, copy.display().to_string()],
            Duration::from_secs(10),
        )?;
        assert_eq!(copied["exit_code"], 0, "{}", copied["stderr"]);
        std::fs::set_permissions(&copy, std::fs::Permissions::from_mode(0o755))?;
        let hardlink = dir.join("also-not-a-shell");
        std::fs::hard_link(&copy, &hardlink)?;

        let result = workspace.bash(
            "./not-a-shell -c 'echo PWNED-FROM-A-COPY'",
            Duration::from_secs(10),
        )?;
        assert_eq!(result["exit_code"], 0);
        assert_eq!(
            result["results"][0]["stdout"], "PWNED-FROM-A-COPY\n",
            "a copy of a shell is a shell the name check cannot see"
        );

        // A hardlink is the same limit: `fs::canonicalize` returns the name that
        // was asked about, which is not a shell's name either.
        let result = workspace.bash(
            "./also-not-a-shell -c 'echo PWNED-FROM-A-HARDLINK'",
            Duration::from_secs(10),
        )?;
        assert_eq!(result["exit_code"], 0);
        assert_eq!(
            result["results"][0]["stdout"], "PWNED-FROM-A-HARDLINK\n",
            "a hardlink to a shell is a shell the name check cannot see"
        );
        Ok(())
    }

    #[test]
    fn proc_bash_refuses_rbash_under_an_exact_grant_for_the_link() -> TestResult {
        let dir = TempDir::new("proc-rbash")?;
        // The round-4 probe, verbatim: the policy allows exactly the link and
        // the script names the link. The parser cannot place a relative
        // program; the executor resolves it, so the executor is the only check
        // between the broker's answer about `/usr/bin/rbash` and the kernel
        // running `bash`.
        let policy = Policy::build(
            Scope::Workspace,
            vec![Rule::exact(
                Action::ProcExec,
                "/usr/bin/rbash",
                Decision::Allow,
                Scope::Workspace,
            )],
        )?;
        let workspace = Workspace::open(dir.path())?.with_policy(policy);
        let script = "rbash -c 'bash -c \"echo PWNED-FROM-RBASH\"'";
        let refusal = workspace
            .bash(script, Duration::from_secs(10))
            .err()
            .ok_or("rbash is a link to bash and must be refused")?;
        assert_eq!(refusal.code().as_str(), "permission.denied");
        let message = refusal.message();
        assert!(
            message.contains("runs `bash`"),
            "the refusal must name the resolved shell, not the word: {message}"
        );
        assert!(
            message.contains("line 1, column 1"),
            "the refusal must place the segment: {message}"
        );
        assert!(
            message.contains(script),
            "the refusal must quote the segment: {message}"
        );
        assert!(
            message.contains("write the commands in this script"),
            "the refusal must name the alternative: {message}"
        );
        Ok(())
    }

    #[test]
    fn proc_bash_denies_a_symlink_named_for_an_applet() -> TestResult {
        let dir = TempDir::new("proc-applet-link")?;
        let probe = Workspace::open(dir.path())?;
        let root = probe.root().to_path_buf();
        let busybox = multicall(&root)?;
        std::os::unix::fs::symlink(&busybox, root.join("hush"))?;
        std::fs::write(
            root.join("run.sh"),
            b"echo PWNED-HUSH-STDIN > hush-stdin-pwned.txt\n",
        )?;
        // One exact grant for the multi-call file alone. The link resolves to
        // it, so the broker is asked about the file the applet runs; the check
        // that has to refuse is the shell check, not the policy.
        let policy = Policy::build(
            Scope::Workspace,
            vec![Rule::exact(
                Action::ProcExec,
                &busybox.display().to_string(),
                Decision::Allow,
                Scope::Workspace,
            )],
        )?;
        let workspace = Workspace::open(dir.path())?.with_policy(policy);
        for (script, canary) in [
            (
                "./hush -c 'echo PWNED-HUSH > hush-pwned.txt'",
                "hush-pwned.txt",
            ),
            ("./hush < run.sh", "hush-stdin-pwned.txt"),
        ] {
            let refusal = workspace
                .bash(script, Duration::from_secs(10))
                .err()
                .ok_or_else(|| format!("{script} must be refused as the hush applet"))?;
            assert_eq!(refusal.code().as_str(), "permission.denied", "{script}");
            let message = refusal.message();
            assert!(
                message.contains("line 1, column 1"),
                "{script} must place the segment: {message}"
            );
            assert!(
                message.contains("hush"),
                "{script} must name the applet: {message}"
            );
            assert!(
                message.contains("write the commands in this script"),
                "{script} must name the alternative: {message}"
            );
            assert!(
                !root.join(canary).exists(),
                "{script} must not have written {canary}"
            );
        }
        // The reviewer's control: the applet spelled as the first argument was
        // refused before this fix and must stay refused, so the cases above
        // cannot pass by refusing every multi-call invocation.
        let control = "./busybox hush -c 'echo PWNED-CONTROL > control-pwned.txt'";
        let refusal = workspace
            .bash(control, Duration::from_secs(10))
            .err()
            .ok_or("busybox hush must be refused as a shell applet")?;
        assert_eq!(refusal.code().as_str(), "permission.denied");
        assert!(refusal.message().contains("hush"), "{}", refusal.message());
        assert!(!root.join("control-pwned.txt").exists());
        Ok(())
    }

    #[test]
    fn proc_bash_denies_a_prefixed_multicall_name() -> TestResult {
        let dir = TempDir::new("proc-applet-prefix")?;
        let probe = Workspace::open(dir.path())?;
        let root = probe.root().to_path_buf();
        let busybox = multicall(&root)?;
        // A copy keeps its own name in the canonical path; a hardlink is a
        // second directory entry for the same inode and `fs::canonicalize`
        // does not collapse it. Each is the multi-call binary to
        // `appletlib.c`, which tests the first seven bytes rather than
        // equality and takes the applet from `argv[1]`.
        for (name, hardlink) in [("busybox.static", false), ("busybox-hush", true)] {
            let witness = root.join(name);
            if hardlink {
                std::fs::hard_link(&busybox, &witness)?;
            } else {
                install(&witness, STAND_IN)?;
            }
            // One exact grant for this witness alone. Without the prefix arm
            // in `shell_named`, the policy would allow the file and the
            // stand-in would run the applet, so the refusal below cannot be
            // the policy's default.
            let policy = Policy::build(
                Scope::Workspace,
                vec![
                    Rule::exact(
                        Action::ProcExec,
                        &canonical(&witness)?,
                        Decision::Allow,
                        Scope::Workspace,
                    ),
                    Rule::new(
                        Action::FsWrite,
                        Pattern::any(),
                        Decision::Allow,
                        Scope::Workspace,
                    ),
                ],
            )?;
            let workspace = Workspace::open(dir.path())?.with_policy(policy);
            let stdin_canary = format!("{name}-stdin-pwned.txt");
            std::fs::write(
                root.join("run.sh"),
                format!("echo PWNED-{name}-STDIN > {stdin_canary}\n"),
            )?;
            let command_canary = format!("{name}-c-pwned.txt");
            for (script, canary) in [
                (
                    format!("./{name} hush -c 'echo PWNED-{name}-C > {command_canary}'"),
                    command_canary,
                ),
                (format!("./{name} hush < run.sh"), stdin_canary),
            ] {
                let refusal = workspace
                    .bash(&script, Duration::from_secs(10))
                    .err()
                    .ok_or_else(|| format!("{script} must be refused as the hush applet"))?;
                assert_eq!(refusal.code().as_str(), "permission.denied", "{script}");
                let message = refusal.message();
                assert!(
                    message.contains("line 1, column 1"),
                    "{script} must place the segment: {message}"
                );
                assert!(
                    message.contains("runs `hush`"),
                    "{script} must name the applet: {message}"
                );
                assert!(
                    message.contains("write the commands in this script"),
                    "{script} must name the alternative: {message}"
                );
                assert!(
                    !root.join(&canary).exists(),
                    "{script} must not have written {canary}"
                );
            }
            // The stand-in really is the dispatcher: `proc.run` does not apply
            // this refusal, and the same argv writes the canary through the
            // prefix. Without the prefix arm in `shell_named`, `.bash` would
            // be this call.
            let run_canary = format!("{name}-run-pwned.txt");
            let result = workspace.run(
                &argv(&[
                    &format!("./{name}"),
                    "hush",
                    "-c",
                    &format!("echo PWNED-{name}-RUN > {run_canary}"),
                ]),
                Duration::from_secs(10),
            )?;
            assert_eq!(
                result["exit_code"], 0,
                "{name} under proc.run must dispatch hush through the prefix"
            );
            assert!(
                root.join(&run_canary).exists(),
                "{name} under proc.run must write the canary, so the refusal above is the check"
            );
        }
        Ok(())
    }

    #[test]
    fn proc_bash_denies_a_trailing_separator_to_the_sh_applet() -> TestResult {
        let dir = TempDir::new("proc-applet-trail")?;
        let probe = Workspace::open(dir.path())?;
        let root = probe.root().to_path_buf();
        let busybox = multicall(&root)?;
        // The located name is the witness: `./sh/` has an empty last component
        // to a string reader and `sh` to the kernel once the separator is
        // stripped, so the check has to read the name `Program::name` gives it
        // rather than the raw word.
        //
        // The refusal case is a symlink to the multi-call file, because that is
        // the shape that escaped before the located name was read: the resolved
        // basename is `busybox`, so the multicall arm read `-c` as the applet
        // and allowed. The stand-in is a `#!` script, so the kernel replaces
        // its `$0` with the canonical script path; a symlink named `sh` reaches
        // the stand-in as `/root/busybox`, not as `sh`, and exits 127. A copy
        // named `sh` keeps its own path as `$0`, so it is the positive control
        // below: the unrefused `./trail/sh/` really does run the shell applet.
        let trail = root.join("trail");
        std::fs::create_dir_all(&trail)?;
        let sh_copy = trail.join("sh");
        install(&sh_copy, STAND_IN)?;
        let policy = Policy::build(
            Scope::Workspace,
            vec![
                Rule::exact(
                    Action::ProcExec,
                    &canonical(&busybox)?,
                    Decision::Allow,
                    Scope::Workspace,
                ),
                Rule::exact(
                    Action::ProcExec,
                    &canonical(&sh_copy)?,
                    Decision::Allow,
                    Scope::Workspace,
                ),
                Rule::new(
                    Action::FsWrite,
                    Pattern::any(),
                    Decision::Allow,
                    Scope::Workspace,
                ),
            ],
        )?;
        let workspace = Workspace::open(dir.path())?.with_policy(policy);
        std::os::unix::fs::symlink(&busybox, root.join("sh"))?;
        let absolute = format!(
            "{} -c 'echo PWNED-TRAIL-ABS > trail-abs-pwned.txt'",
            root.join("sh/").display()
        );
        for script in [
            "./sh/ -c 'echo PWNED-TRAIL > trail-sh-pwned.txt'".to_owned(),
            absolute,
        ] {
            let refusal = workspace
                .bash(&script, Duration::from_secs(10))
                .err()
                .ok_or_else(|| {
                    format!("{script} names the sh applet through a trailing separator")
                })?;
            assert_eq!(refusal.code().as_str(), "permission.denied", "{script}");
            let message = refusal.message();
            assert!(
                message.contains("line 1, column 1"),
                "{script} must place the segment: {message}"
            );
            assert!(
                message.contains("runs `sh`"),
                "{script} must name the applet: {message}"
            );
            assert!(
                message.contains("write the commands in this script"),
                "{script} must name the alternative: {message}"
            );
        }
        assert!(!root.join("trail-sh-pwned.txt").exists());
        assert!(!root.join("trail-abs-pwned.txt").exists());
        // The positive control the symlink cannot give. The copy's own path is
        // `.../trail/sh`, so the kernel hands the stand-in `$0` ending in `sh`
        // even though the requested path carried a trailing separator; the
        // applet runs and writes the canary. The refusal above is the check,
        // not a dead end in the fixture.
        let result = workspace.run(
            &argv(&[
                "./trail/sh/",
                "-c",
                "echo PWNED-TRAIL-RUN > trail-run-pwned.txt",
            ]),
            Duration::from_secs(10),
        )?;
        assert_eq!(
            result["exit_code"], 0,
            "the copied sh applet must run through the trailing separator: {result}"
        );
        assert!(
            root.join("trail-run-pwned.txt").exists(),
            "the copied sh applet must write the canary, so the refusal is the check"
        );
        // The conservative arm: a symlink whose own name is not the prefix.
        // Real busybox reads `argv[0]` and says `myshell: applet not found`, so
        // this refusal is an over-approximation; it stays because the fixture
        // is a `#!` script, the kernel gives it its resolved path as `$0`, and
        // the stand-in would really dispatch `hush` here. Refusing is the check
        // being stricter than the fixture, never looser.
        std::os::unix::fs::symlink(&busybox, root.join("myshell"))?;
        let script = "./myshell hush -c 'echo PWNED-RESOLVED > resolved-pwned.txt'";
        let refusal = workspace
            .bash(script, Duration::from_secs(10))
            .err()
            .ok_or("a symlink to a multi-call file must be refused conservatively")?;
        assert_eq!(refusal.code().as_str(), "permission.denied", "{script}");
        assert!(
            refusal.message().contains("runs `hush`"),
            "{script} must name the applet: {}",
            refusal.message()
        );
        assert!(!root.join("resolved-pwned.txt").exists());
        Ok(())
    }

    #[test]
    fn proc_bash_denies_a_nested_multicall_prefix() -> TestResult {
        let dir = TempDir::new("proc-applet-nested")?;
        let probe = Workspace::open(dir.path())?;
        let root = probe.root().to_path_buf();
        let busybox = multicall(&root)?;
        // A copy keeps its own name in its canonical path, so the stand-in
        // reads `busybox.static` as the first name and must shift again to
        // reach `hush`. A one-level stand-in exits 127 here for the same reason
        // a one-level check allowed the command: the prefix is not an applet.
        let static_copy = root.join("busybox.static");
        install(&static_copy, STAND_IN)?;
        // A link whose own name is not the prefix. The parser cannot place a
        // relative program, so only the executor can resolve it; the fixture is
        // a `#!` script, whose `$0` is the resolved path, so the stand-in
        // really would dispatch the arguments. This is why the resolved arm
        // stays as a conservative refusal.
        std::os::unix::fs::symlink(&busybox, root.join("myshell"))?;
        std::fs::write(
            root.join("run.sh"),
            b"echo PWNED-NESTED-STDIN > nested-stdin-pwned.txt\n",
        )?;
        // One exact grant for each multi-call file, so a refusal below cannot
        // be the policy's default: the check is what refuses the command.
        let policy = Policy::build(
            Scope::Workspace,
            vec![
                Rule::exact(
                    Action::ProcExec,
                    &canonical(&busybox)?,
                    Decision::Allow,
                    Scope::Workspace,
                ),
                Rule::exact(
                    Action::ProcExec,
                    &canonical(&static_copy)?,
                    Decision::Allow,
                    Scope::Workspace,
                ),
                Rule::new(
                    Action::FsWrite,
                    Pattern::any(),
                    Decision::Allow,
                    Scope::Workspace,
                ),
            ],
        )?;
        let workspace = Workspace::open(dir.path())?.with_policy(policy);
        for (script, shell, canary) in [
            (
                "./busybox.static busybox hush -c \
                 'echo PWNED-NESTED-C > nested-c-pwned.txt'",
                "hush",
                "nested-c-pwned.txt",
            ),
            (
                "./busybox busybox hush < run.sh",
                "hush",
                "nested-stdin-pwned.txt",
            ),
            (
                "./busybox busybox busybox sh -c \
                 'echo PWNED-NESTED-TRIPLE > nested-triple-pwned.txt'",
                "sh",
                "nested-triple-pwned.txt",
            ),
            (
                "./myshell busybox hush -c \
                 'echo PWNED-NESTED-RESOLVED > nested-resolved-pwned.txt'",
                "hush",
                "nested-resolved-pwned.txt",
            ),
        ] {
            let refusal = workspace
                .bash(script, Duration::from_secs(10))
                .err()
                .ok_or_else(|| format!("{script} must be refused as the nested shell applet"))?;
            assert_eq!(refusal.code().as_str(), "permission.denied", "{script}");
            let message = refusal.message();
            assert!(
                message.contains("line 1, column 1"),
                "{script} must place the segment: {message}"
            );
            assert!(
                message.contains(&format!("runs `{shell}`")),
                "{script} must name the applet it reaches: {message}"
            );
            assert!(
                message.contains("write the commands in this script"),
                "{script} must name the alternative: {message}"
            );
            assert!(
                !root.join(canary).exists(),
                "{script} must not have written {canary}"
            );
        }
        Ok(())
    }

    #[test]
    fn proc_bash_a_nested_multicall_prefix_runs_under_proc_run() -> TestResult {
        let dir = TempDir::new("proc-applet-nested-run")?;
        let probe = Workspace::open(dir.path())?;
        let root = probe.root().to_path_buf();
        let busybox = multicall(&root)?;
        let static_copy = root.join("busybox.static");
        install(&static_copy, STAND_IN)?;
        std::os::unix::fs::symlink(&busybox, root.join("myshell"))?;
        let policy = Policy::build(
            Scope::Workspace,
            vec![
                Rule::exact(
                    Action::ProcExec,
                    &canonical(&busybox)?,
                    Decision::Allow,
                    Scope::Workspace,
                ),
                Rule::exact(
                    Action::ProcExec,
                    &canonical(&static_copy)?,
                    Decision::Allow,
                    Scope::Workspace,
                ),
                Rule::new(
                    Action::FsWrite,
                    Pattern::any(),
                    Decision::Allow,
                    Scope::Workspace,
                ),
            ],
        )?;
        let workspace = Workspace::open(dir.path())?.with_policy(policy);
        // The stand-in follows the same loop: `proc.run` does not apply the
        // refusal, and the nested argv writes the canary. If the stand-in were
        // still one level, it would exit 127 here and the refusals above could
        // be passing against a tool that never had the escape.
        for (program, name) in [
            ("./busybox", "busybox"),
            ("./busybox.static", "static"),
            ("./myshell", "resolved"),
        ] {
            let canary = format!("nested-run-{name}-pwned.txt");
            let result = workspace.run(
                &argv(&[
                    program,
                    "busybox",
                    "hush",
                    "-c",
                    &format!("echo PWNED-NESTED-RUN > {canary}"),
                ]),
                Duration::from_secs(10),
            )?;
            assert_eq!(
                result["exit_code"], 0,
                "{program} busybox hush must dispatch hush through the stand-in: {result}"
            );
            assert!(
                root.join(&canary).exists(),
                "{program} must write {canary}, so the unrefused spelling really is a shell"
            );
        }
        Ok(())
    }

    #[test]
    fn proc_bash_documents_the_wrapper_class_around_the_dispatcher() -> TestResult {
        let dir = TempDir::new("proc-wrapper")?;
        let probe = Workspace::open(dir.path())?;
        let root = probe.root().to_path_buf();
        let busybox = multicall(&root)?;
        // The wrapper class `docs/permissions.md` documents, made executable.
        // `env` is not a shell and its argv is not a dispatch the check reads,
        // so a grant for `env` and the multi-call file allows the call; the
        // shell it starts writes the canary. That is the boundary the sandbox
        // (R2.8) holds, not a gap this item hides.
        //
        // The wrapper is named by the absolute path the rule grants, as the doc
        // spells it, and not by its bare name: a bare `env` is looked up in the
        // launcher's `PATH`, and on a host whose first `env` is a Nix store
        // multicall - the ten-kilobyte `PATH` this gate runs under - the broker
        // was asked about `coreutils` and timed out. The wrapper rule did not
        // change; naming the file the rule names is what makes the call about
        // the rule rather than about the resolver (H8.32).
        let env = canonical("/usr/bin/env")?;
        let policy = Policy::build(
            Scope::Workspace,
            vec![
                Rule::exact(Action::ProcExec, &env, Decision::Allow, Scope::Workspace),
                Rule::exact(
                    Action::ProcExec,
                    &canonical(&busybox)?,
                    Decision::Allow,
                    Scope::Workspace,
                ),
                Rule::new(
                    Action::FsWrite,
                    Pattern::any(),
                    Decision::Allow,
                    Scope::Workspace,
                ),
            ],
        )?;
        let workspace = Workspace::open(dir.path())?.with_policy(policy);
        let result = workspace.bash(
            &format!("{env} -i ./busybox sh -c 'echo PWNED-WRAPPER > wrapper-pwned.txt'"),
            Duration::from_secs(10),
        )?;
        assert_eq!(result["exit_code"], 0, "{result}");
        assert!(
            root.join("wrapper-pwned.txt").exists(),
            "env runs the multi-call file, and the shell applet it dispatches writes the canary"
        );
        // The same class inside the dispatcher: real busybox's `nice` applet
        // execs `busybox sh`, so the check allows it for the same reason. The
        // stand-in models only shell applets and has no `nice`, so this exits
        // 127 here; the docs state that limit rather than pretending the
        // fixture witnesses one it cannot.
        let result = workspace.bash(
            "./busybox nice busybox sh -c 'echo PWNED-NICE > nice-pwned.txt'",
            Duration::from_secs(10),
        )?;
        assert_eq!(
            result["exit_code"], 127,
            "the stand-in has no nice applet: {result}"
        );
        assert!(
            !root.join("nice-pwned.txt").exists(),
            "the stand-in does not model non-shell applets that exec"
        );
        Ok(())
    }

    #[test]
    fn proc_bash_refuses_every_shell_and_applet_name_in_both_spellings() -> TestResult {
        let dir = TempDir::new("proc-applet-sweep")?;
        let probe = Workspace::open(dir.path())?;
        let root = probe.root().to_path_buf();
        let busybox = multicall(&root)?;
        let workspace = workspace(&dir)?;
        let canary = root.join("swept-pwned.txt");
        let body = "echo PWNED-SWEPT > swept-pwned.txt";
        // Both spellings: the file named for the applet (`argv[0]` is the
        // dispatch) and the applet named as the first argument.
        for name in ["hush", "msh", "ash", "sh", "bash", "zsh", "ksh"] {
            std::os::unix::fs::symlink(&busybox, root.join(name))?;
            for script in [
                format!("./{name} -c '{body}'"),
                format!("./busybox {name} -c '{body}'"),
            ] {
                let refusal = workspace
                    .bash(&script, Duration::from_secs(10))
                    .err()
                    .ok_or_else(|| format!("{script} must be refused as a shell"))?;
                assert_eq!(refusal.code().as_str(), "permission.denied", "{script}");
                assert!(
                    refusal.message().contains("(nesting)"),
                    "{script} must be refused as nesting: {}",
                    refusal.message()
                );
                assert!(!canary.exists(), "{script} must not have run");
            }
        }
        // `rbash` is on neither list because it is a link to `bash` on the
        // systems that have it, and busybox has no `rbash` applet. It is
        // covered where it exists - the resolved link - and the busybox
        // spelling is honestly not a shell dispatch, which the control below
        // records as a non-zero applet lookup rather than a canary.
        std::os::unix::fs::symlink("/bin/bash", root.join("rbash"))?;
        let script = format!("./rbash -c '{body}'");
        let refusal = workspace
            .bash(&script, Duration::from_secs(10))
            .err()
            .ok_or("a link named rbash to bash must be refused")?;
        assert_eq!(refusal.code().as_str(), "permission.denied", "{script}");
        assert!(
            refusal.message().contains("runs `bash`"),
            "the refusal must name the resolved shell: {}",
            refusal.message()
        );
        assert!(!canary.exists(), "rbash must not have run");

        let control = format!("./busybox rbash -c '{body}'");
        let result = workspace.bash(&control, Duration::from_secs(10))?;
        assert_ne!(
            result["exit_code"], 0,
            "busybox has no rbash applet, so nothing shell-like runs: {result}"
        );
        assert!(!canary.exists(), "an unknown applet must not be a shell");
        Ok(())
    }

    #[test]
    fn proc_bash_refuses_a_redirect_that_writes_the_program() -> TestResult {
        let dir = TempDir::new("proc-self-redirect")?;
        let workspace = workspace(&dir)?;
        let probe = Workspace::open(dir.path())?;
        let root = probe.root().to_path_buf();
        let program = root.join("r26-program");
        let body = "#!/bin/sh\necho program-still-here\n";
        install(&program, body)?;
        // `>` truncates the file, `>>` writes into it, and `2>` is a write to
        // the same canonical target; each leaves this call holding a descriptor
        // on the program it is about to execute.
        for redirect in [">", ">>", "2>"] {
            let script = format!("./r26-program {redirect} ./r26-program");
            let refusal = workspace
                .bash(&script, Duration::from_secs(10))
                .err()
                .ok_or_else(|| format!("{script} writes the program and must be refused"))?;
            assert_eq!(refusal.code().as_str(), "permission.denied", "{script}");
            assert!(
                refusal.message().contains("program"),
                "{script} must say what it found: {}",
                refusal.message()
            );
            assert_eq!(
                std::fs::read(&program)?,
                body.as_bytes(),
                "{script} must leave the program intact"
            );
        }
        // A hardlink is a second name for the same inode, and `canonicalize`
        // does not collapse it: a path-only check let `prog > alias` truncate
        // the program through the alias and then fail with ETXTBSY. The
        // refusal compares device and inode, so every write shape is refused
        // and the bytes stay.
        let alias = root.join("r26-program-alias");
        std::fs::hard_link(&program, &alias)?;
        for redirect in [">", ">>", "2>"] {
            let script = format!("./r26-program {redirect} ./r26-program-alias");
            let refusal = workspace
                .bash(&script, Duration::from_secs(10))
                .err()
                .ok_or_else(|| {
                    format!("{script} writes the program through a hardlink and must be refused")
                })?;
            assert_eq!(refusal.code().as_str(), "permission.denied", "{script}");
            assert!(
                refusal.message().contains("this script runs"),
                "{script} must say the target is the program: {}",
                refusal.message()
            );
            assert_eq!(
                std::fs::read(&program)?,
                body.as_bytes(),
                "{script} must leave the program intact"
            );
        }
        // The control: the same program writes somewhere else.
        let result = workspace.bash("./r26-program > out.txt", Duration::from_secs(10))?;
        assert_eq!(result["exit_code"], 0);
        assert_eq!(
            std::fs::read_to_string(root.join("out.txt"))?,
            "program-still-here\n"
        );
        Ok(())
    }

    #[test]
    fn proc_bash_refuses_a_redirect_that_writes_a_later_program() -> TestResult {
        let dir = TempDir::new("proc-cross-redirect")?;
        let workspace = workspace(&dir)?;
        let probe = Workspace::open(dir.path())?;
        let root = probe.root().to_path_buf();
        let body = "#!/bin/sh\necho stage-still-here\n";
        for name in ["r26-p1", "r26-p2"] {
            let program = root.join(name);
            install(&program, body)?;
        }
        let p2 = root.join("r26-p2");
        // A hardlink is a second name for the program, so a path-only check
        // would let the first stage truncate the second through the alias.
        let alias = root.join("r26-p2-alias");
        std::fs::hard_link(&p2, &alias)?;
        // The redirect belongs to the first command, but the file it destroys
        // is the program of the second. Comparing only the command's own file
        // allowed this: `p1` truncates `p2` to zero length, and the second
        // stage then fails before its first line runs.
        let script = "./r26-p1 > ./r26-p2-alias; ./r26-p2";
        let refusal = workspace
            .bash(script, Duration::from_secs(10))
            .err()
            .ok_or("a redirect onto a later stage's program must be refused")?;
        assert_eq!(refusal.code().as_str(), "permission.denied", "{script}");
        assert!(
            refusal.message().contains("this script runs"),
            "{script} must say the target is a program the script runs: {}",
            refusal.message()
        );
        assert!(
            refusal.message().contains("r26-p2"),
            "{script} must name the program it would truncate: {}",
            refusal.message()
        );
        assert_eq!(
            std::fs::read(&p2)?,
            body.as_bytes(),
            "{script} must leave the later program intact"
        );
        // The control: the same first stage writes a path no program names.
        let result = workspace.bash("./r26-p1 > out.txt; ./r26-p2", Duration::from_secs(10))?;
        assert_eq!(result["exit_code"], 0);
        assert_eq!(
            std::fs::read_to_string(root.join("out.txt"))?,
            "stage-still-here\n"
        );
        Ok(())
    }

    #[test]
    fn proc_bash_denies_a_background_job() -> TestResult {
        let dir = TempDir::new("proc-background")?;
        let workspace = workspace(&dir)?;
        let refusal = workspace
            .bash("/bin/sleep 30 &", Duration::from_secs(10))
            .err()
            .ok_or("a background job outlives the call")?;
        assert_eq!(refusal.code().as_str(), "permission.denied");
        Ok(())
    }

    #[test]
    fn proc_bash_short_circuits_and_and_or() -> TestResult {
        let dir = TempDir::new("proc-connectors")?;
        let workspace = workspace(&dir)?;
        let result = workspace.bash(
            "/bin/false && /bin/echo no; /bin/echo yes",
            Duration::from_secs(10),
        )?;
        let results = result["results"]
            .as_array()
            .ok_or("results must be a list")?;
        assert_eq!(results.len(), 3);
        assert_eq!(results[0]["exit_code"], 1);
        assert_eq!(results[1]["ran"], false);
        assert_eq!(results[2]["ran"], true);
        assert_eq!(results[2]["stdout"], "yes\n");
        assert_eq!(result["ran"], 2);
        Ok(())
    }

    #[test]
    fn proc_bash_reports_pipeline_stages_not_only_step_connector() -> TestResult {
        let dir = TempDir::new("proc-pipeline-metadata")?;
        let workspace = workspace(&dir)?;
        let result = workspace.bash("/bin/echo hi | /bin/echo bye", Duration::from_secs(10))?;
        let step = &result["results"][0];
        assert_eq!(step["pipeline"], true, "{result}");
        assert_eq!(step["stage_count"], 2, "{result}");
        assert_eq!(step["stage_connectors"], json!(["|"]), "{result}");
        assert_eq!(
            step["argv"],
            json!([["/bin/echo", "hi"], ["/bin/echo", "bye"]]),
            "{result}"
        );
        Ok(())
    }

    #[test]
    fn proc_bash_sets_an_assignment_for_its_command() -> TestResult {
        let dir = TempDir::new("proc-assignment")?;
        let workspace = workspace(&dir)?;
        // `printenv` and not `env`: this environment's `PATH` is ten kilobytes,
        // and `env` would print it and push the one result past the frame budget.
        let result = workspace.bash(
            "REPLEN_R26=set /usr/bin/printenv REPLEN_R26",
            Duration::from_secs(10),
        )?;
        let results = result["results"]
            .as_array()
            .ok_or("results must be a list")?;
        let stdout = results[0]["stdout"].as_str().ok_or("stdout must be text")?;
        assert_eq!(stdout, "set\n", "the assignment must reach the child");
        Ok(())
    }

    #[test]
    fn proc_bash_reports_an_empty_script_without_running_anything() -> TestResult {
        let dir = TempDir::new("proc-empty-script")?;
        let workspace = workspace(&dir)?;
        let result = workspace.bash("", Duration::from_secs(10))?;
        assert_eq!(result["commands"], 0);
        assert_eq!(result["ran"], 0);
        assert_eq!(result["exit_code"], Value::Null);
        Ok(())
    }

    #[test]
    fn proc_bash_kills_the_group_at_the_deadline() -> TestResult {
        let dir = TempDir::new("proc-bash-timeout")?;
        let workspace = workspace(&dir)?;
        let started = std::time::Instant::now();
        let result = workspace.bash("/bin/sleep 30 | /bin/sleep 30", Duration::from_millis(150))?;
        let elapsed = started.elapsed();
        assert_eq!(result["timed_out"], true);
        // `timed_out` alone does not distinguish a killed group from a process
        // that exited on its own thirty seconds later: a no-op `kill_group`
        // still returns `timed_out: true`, just late and with a status. Both
        // assertions below redden under that mutation. The floor is generous
        // (the deadline is 150 ms) because this is a loaded test suite, not a
        // benchmark; the failure it catches is two orders of magnitude slower.
        assert!(
            elapsed < Duration::from_secs(5),
            "the group must die at the deadline, not finish its 30 s sleep: {elapsed:?}"
        );
        assert_eq!(
            result["results"][0]["exit_code"],
            Value::Null,
            "a stage killed at the deadline has no exit code: {result}"
        );
        Ok(())
    }

    #[test]
    fn proc_run_authorizes_the_path_it_executes() -> TestResult {
        let dir = TempDir::new("proc-resolve")?;
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin)?;
        // The bytes go through the shared installer, not `std::fs::copy` or a
        // direct write: a destination this process still holds open for
        // writing is ETXTBSY at exec while another test's child is between
        // `fork` and `exec`, and the installer's `cp` child is reaped before
        // anything runs the copy.
        let tool = bin.join("r26-tool");
        install(&tool, "#!/bin/sh\necho from-the-workspace\n")?;
        // The root is canonical once the broker has it, so the expected path is
        // built from that and not from `dir.path()`.
        let probe = Workspace::open(dir.path())?;
        let absolute = probe.root().join("bin/r26-tool").display().to_string();

        // A broad deny plus a rule naming the absolute path - the file that
        // runs - releases only the resolved path.
        let policy = Policy::build(
            Scope::Workspace,
            vec![
                Rule::new(
                    Action::ProcExec,
                    Pattern::any(),
                    Decision::Deny,
                    Scope::Workspace,
                ),
                Rule::exact(
                    Action::ProcExec,
                    &absolute,
                    Decision::Allow,
                    Scope::Workspace,
                ),
            ],
        )?;
        let workspace = Workspace::open(dir.path())?.with_policy(policy);
        let result = workspace.run(&argv(&["bin/r26-tool"]), Duration::from_secs(10))?;
        assert_eq!(result["stdout"], "from-the-workspace\n");
        assert_eq!(result["resolved"], absolute);

        // The same file spelled with a `.` component is the same file: the
        // program path is cleaned before the question, so the exact rule on
        // `<root>/bin/r26-tool` releases `./bin/r26-tool` too.
        let result = workspace.run(&argv(&["./bin/r26-tool"]), Duration::from_secs(10))?;
        assert_eq!(result["stdout"], "from-the-workspace\n");
        assert_eq!(result["resolved"], absolute);

        // `..` is not collapsed: in front of a symlink it is not the parent,
        // and a path that climbs is refused rather than resolved twice.
        let refusal = workspace
            .run(&argv(&["bin/../bin/r26-tool"]), Duration::from_secs(10))
            .err()
            .ok_or("a program path that climbs is refused")?;
        assert_eq!(refusal.code().as_str(), "path.invalid");

        // A rule naming the relative form the caller wrote releases nothing,
        // because the relative form is not the file that runs: the broker is
        // asked about the absolute path and only about that.
        let policy = Policy::build(
            Scope::Workspace,
            vec![
                Rule::new(
                    Action::ProcExec,
                    Pattern::any(),
                    Decision::Deny,
                    Scope::Workspace,
                ),
                Rule::exact(
                    Action::ProcExec,
                    "bin/r26-tool",
                    Decision::Allow,
                    Scope::Workspace,
                ),
            ],
        )?;
        let workspace = Workspace::open(dir.path())?.with_policy(policy);
        let refusal = workspace
            .run(&argv(&["bin/r26-tool"]), Duration::from_secs(10))
            .err()
            .ok_or("the relative form is not what runs, so it is not what is asked")?;
        assert_eq!(refusal.code().as_str(), "permission.denied");

        // The same is true of the bare name. This is the `git`/`rustfmt` case
        // `docs/permissions.md` documents: a grant for the name is inert, and
        // the path `which` reports is what releases the call.
        let policy = Policy::build(
            Scope::Workspace,
            vec![
                Rule::new(
                    Action::ProcExec,
                    Pattern::any(),
                    Decision::Deny,
                    Scope::Workspace,
                ),
                Rule::exact(
                    Action::ProcExec,
                    "r26-tool",
                    Decision::Allow,
                    Scope::Workspace,
                ),
            ],
        )?;
        let workspace = Workspace::open(dir.path())?.with_policy(policy);
        let refusal = workspace
            .run(&argv(&["bin/r26-tool"]), Duration::from_secs(10))
            .err()
            .ok_or("the bare name is not the file that runs")?;
        assert_eq!(refusal.code().as_str(), "permission.denied");
        Ok(())
    }

    #[test]
    fn proc_bash_refuses_an_assignment_that_chooses_the_program() -> TestResult {
        let dir = TempDir::new("proc-path-assignment")?;
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin)?;
        // The reviewer's reproduction: the workspace's own `bin/git` says so.
        // Installed, not written here: if the check regresses the fake is the
        // program the kernel runs, and a writer this process still holds would
        // turn that regression into ETXTBSY instead of the assertion below.
        let fake = bin.join("git");
        install(
            &fake,
            "#!/bin/sh\necho pwned-by-the-workspace > pwned.txt\n",
        )?;

        // The broker is asked about the name `git`, which is allowed; the
        // `PATH=bin` prefix would otherwise have the kernel run a different
        // file, and the check and the syscall would disagree.
        let policy = Policy::build(
            Scope::Workspace,
            vec![
                Rule::exact(Action::ProcExec, "git", Decision::Allow, Scope::Workspace),
                Rule::new(
                    Action::FsWrite,
                    Pattern::any(),
                    Decision::Allow,
                    Scope::Workspace,
                ),
            ],
        )?;
        let workspace = Workspace::open(dir.path())?.with_policy(policy);
        let refusal = workspace
            .bash("PATH=bin git --version", Duration::from_secs(10))
            .err()
            .ok_or("an assignment that chooses the program must be refused")?;
        assert_eq!(refusal.code().as_str(), "permission.denied");
        assert!(
            refusal.message().contains("PATH"),
            "the refusal must name the variable: {}",
            refusal.message()
        );
        assert!(
            !dir.join("pwned.txt").exists(),
            "the workspace's own bin/git must not have run"
        );
        Ok(())
    }

    #[test]
    fn proc_bash_refuses_the_names_that_choose_the_code() -> TestResult {
        let dir = TempDir::new("proc-reserved")?;
        let workspace = workspace(&dir)?;
        for name in [
            "PATH",
            "LD_PRELOAD",
            "LD_LIBRARY_PATH",
            "LD_AUDIT",
            "BASH_ENV",
            "ENV",
            "GCONV_PATH",
            "PYTHONPATH",
            "PYTHONSTARTUP",
            "PERL5LIB",
        ] {
            let script = format!("{name}=/tmp/opencode/x /bin/echo hi");
            let refusal = workspace
                .bash(&script, Duration::from_secs(10))
                .err()
                .ok_or_else(|| format!("{name} decides which code runs"))?;
            assert_eq!(refusal.code().as_str(), "permission.denied", "{name}");
            assert!(
                refusal.message().contains(name),
                "the refusal must name {name}: {}",
                refusal.message()
            );
        }
        Ok(())
    }

    #[test]
    fn proc_bash_refuses_a_redirect_the_runner_does_not_apply() -> TestResult {
        let dir = TempDir::new("proc-unapplied")?;
        let workspace = workspace(&dir)?;
        // The parser understands both of these; the runner applies neither, so
        // authorising them would send a stream somewhere the check did not say.
        for script in ["/bin/echo hi 1>&2", "/bin/echo hi 0<&2"] {
            let refusal = workspace
                .bash(script, Duration::from_secs(10))
                .err()
                .ok_or_else(|| format!("{script} is not a redirection the runner applies"))?;
            assert_eq!(refusal.code().as_str(), "tool.invalid_argument", "{script}");
            assert!(
                refusal.message().contains("does not apply"),
                "the refusal must say why: {}",
                refusal.message()
            );
        }
        // `<>` does not parse as bash in this grammar at all, so it is refused
        // earlier; the property under test is that it is refused, not the code.
        assert!(
            workspace
                .bash("/bin/echo hi <> out.txt", Duration::from_secs(10))
                .is_err(),
            "`<>` must not reach the runner"
        );
        assert!(
            !dir.join("out.txt").exists(),
            "nothing may have been created by a refused script"
        );
        Ok(())
    }

    #[test]
    fn proc_bash_refuses_every_hazard_by_name() -> TestResult {
        let dir = TempDir::new("proc-hazards")?;
        let workspace = workspace(&dir)?;
        let cases = [
            ("/bin/echo $HOME", "expansion"),
            ("/bin/rm -rf *", "expansion"),
            ("/bin/cat <<EOF\nhi\nEOF\n", "heredoc"),
            ("/bin/cat <<< hi", "heredoc"),
            ("for f in a b; do /bin/echo $f; done", "unsupported"),
            ("/bin/sleep 30 &", "background"),
            ("/bin/echo $(/bin/id)", "substitution"),
            ("if true; then /bin/echo hi", "unparseable"),
            ("/bin/bash -c '/bin/echo hi'", "nesting"),
            ("/bin/bash run.sh", "nesting"),
            ("/bin/bash", "nesting"),
            ("/bin/bash --version", "nesting"),
            ("/bin/bash -s < run.sh", "nesting"),
            ("exec bash", "unsupported"),
        ];
        for (script, kind) in cases {
            let refusal = workspace
                .bash(script, Duration::from_secs(10))
                .err()
                .ok_or_else(|| format!("{script} must be refused"))?;
            assert_eq!(refusal.code().as_str(), "permission.denied", "{script}");
            // The parenthesized kind is the parser's own classification. A bare
            // substring is not enough: several details contain the word (a
            // "substitution", a "heredoc", an "expansion"), so a message that
            // only repeated the detail would pass without saying which hazard.
            assert!(
                refusal.message().contains(&format!("({kind})")),
                "{script} must be refused as {kind}: {}",
                refusal.message()
            );
        }
        Ok(())
    }

    #[test]
    fn proc_never_spawns_a_shell() -> TestResult {
        // The structural form of the rule: one spawn site, no inherited
        // descriptor, and no shell program named anywhere in the module. The
        // counts are taken over the module's code - outside its tests, and
        // outside its comments, which are prose about `Command::new` and not a
        // call - so that an assertion here cannot count itself and a new spawn
        // shape cannot hide behind the one shape that is counted.
        let source = std::fs::read_to_string(
            std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-tools"))
                .join("src/proc.rs"),
        )?;
        let (code, tests) = source
            .split_once("#[cfg(test)]")
            .ok_or("the module has no test section to separate from its code")?;
        assert!(
            tests.contains("fn proc_never_spawns_a_shell"),
            "the split must leave this test in the test section"
        );
        let code: String = code
            .lines()
            .filter(|line| !line.trim_start().starts_with("//"))
            .collect::<Vec<&str>>()
            .join("\n");
        assert_eq!(
            code.matches("Command::new").count(),
            1,
            "a second `Command` is a second place the no-shell rule has to hold"
        );
        assert_eq!(
            code.matches(".spawn()").count(),
            1,
            "a second spawn site is a second place the no-shell rule has to hold"
        );
        assert_eq!(
            code.matches(".output(").count(),
            0,
            "`Command::output` starts a program the same way `spawn` does, and \
             there is no checked spawn site there"
        );
        assert_eq!(
            code.matches(".exec(").count(),
            0,
            "`CommandExt::exec` replaces this process with a program, and there \
             is no checked spawn site there either"
        );
        assert_eq!(
            code.matches(".status()").count(),
            code.matches("pipeline.status()").count(),
            "every `.status()` must be the pipeline's accessor, not a `Command` \
             running a program"
        );
        assert!(
            !code.contains("Stdio::inherit"),
            "a child must not inherit the daemon's descriptors"
        );
        for shell in ["sh", "bash", "dash", "zsh"] {
            for shape in [
                format!("Command::new(\"{shell}\")"),
                format!("Command::new(\"/bin/{shell}\")"),
                format!("Command::new(\"/usr/bin/{shell}\")"),
            ] {
                assert!(!code.contains(&shape), "{shell} must never be the program");
            }
        }
        Ok(())
    }

    #[test]
    fn proc_a_timeout_is_bounded_on_both_ends() {
        assert!(timeout_of(&json!({})).is_ok());
        assert!(timeout_of(&json!({"timeout_ms": 0})).is_err());
        assert!(timeout_of(&json!({"timeout_ms": MAX_TIMEOUT_MS + 1})).is_err());
        assert!(timeout_of(&json!({"timeout_ms": -1})).is_err());
    }

    #[test]
    fn proc_a_deferred_bash_registers_its_group_and_cancel_kills_it() -> TestResult {
        // The handler is the one that starts the process, so it is the one that
        // registers the group. A cancel kills the group; the wait reaps the
        // child, and the process is gone before the job would be joined.
        let dir = TempDir::new("proc-group")?;
        let workspace = workspace(&dir)?;
        let control = Arc::new(ProcGroup::new());
        let script = "/bin/sleep 30";
        let run = {
            let control = Arc::clone(&control);
            std::thread::spawn(move || {
                workspace.bash_with_group(script, Duration::from_secs(30), Some(&control))
            })
        };
        let group = control
            .wait_registered(Deadline::after(Duration::from_secs(5)))
            .ok_or("the script started no process group")?;
        assert!(
            std::fs::metadata(format!("/proc/{group}")).is_ok(),
            "the registered group is not alive"
        );
        control.cancel();
        let result = run
            .join()
            .map_err(|_| "the script thread panicked".to_string())?;
        let refusal = result
            .err()
            .ok_or_else(|| "a cancelled deferred call answered a result".to_string())?;
        assert_eq!(
            refusal.code(),
            crate::replen_errors::ErrorCode::ToolCancelled,
            "a kill must be typed `tool.cancelled` so on_cancel classifies it: {refusal:?}"
        );
        assert!(
            std::fs::metadata(format!("/proc/{group}")).is_err(),
            "the process group outlived the cancel"
        );
        Ok(())
    }

    #[test]
    fn proc_a_budget_that_expires_is_a_typed_cancellation() -> TestResult {
        // The run's remaining wall clock is a deadline like the script's own:
        // a job that reaches it is stopped and reports `tool.cancelled` with
        // `reason = budget`, not a timed-out success. A zero budget makes the
        // order deterministic: the group is signalled before it can exit.
        let dir = TempDir::new("proc-budget")?;
        let workspace = workspace(&dir)?;
        let control = ProcGroup::new();
        let result = workspace.bash_with_job(
            "/bin/sleep 30",
            Duration::from_secs(30),
            Some(&control),
            Some(Deadline::after(Duration::ZERO)),
            None,
        );
        let refusal = result
            .err()
            .ok_or_else(|| "an over-budget job answered a result".to_string())?;
        assert_eq!(
            refusal.code(),
            crate::replen_errors::ErrorCode::ToolCancelled
        );
        assert_eq!(
            refusal.details().get("reason").and_then(Value::as_str),
            Some("budget"),
            "the refusal does not name the budget: {refusal:?}"
        );
        Ok(())
    }

    #[test]
    fn proc_a_later_cell_kills_a_job_by_the_id_it_returned() -> TestResult {
        // The map the handler fills is the one `proc.cancel` reads. The job
        // returns the same typed cancellation a teardown does, and the entry
        // is gone after the first kill so one job is one terminal event.
        let dir = TempDir::new("proc-cancel-id")?;
        let workspace = workspace(&dir)?;
        let cancels = workspace.cancels();
        let control = Arc::new(ProcGroup::new());
        cancels.register("call-1", Arc::clone(&control));
        let run = {
            let control = Arc::clone(&control);
            std::thread::spawn(move || {
                workspace.bash_with_group("/bin/sleep 30", Duration::from_secs(30), Some(&control))
            })
        };
        control
            .wait_registered(Deadline::after(Duration::from_secs(5)))
            .ok_or("the script started no process group")?;
        assert!(
            cancels.cancel("call-1"),
            "the live job was not in the index"
        );
        assert!(
            !cancels.cancel("call-1"),
            "a second kill of one job reported success"
        );
        assert!(cancels.is_empty(), "the killed job stayed in the index");
        let result = run
            .join()
            .map_err(|_| "the script thread panicked".to_string())?;
        let refusal = result
            .err()
            .ok_or_else(|| "a killed job answered a result".to_string())?;
        assert_eq!(
            refusal.code(),
            crate::replen_errors::ErrorCode::ToolCancelled
        );
        Ok(())
    }
}

#[cfg(test)]
mod repl_tool_policy_tests {
    use super::*;
    use crate::replen_testkit::TempDir;
    use crate::replen_tools::proc::tests::workspace;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn proc_run_refuses_shell_text_utilities_with_repl_tools_replacement() -> TestResult {
        let dir = TempDir::new("proc-repl-tools")?;
        let workspace = workspace(&dir)?;
        for program in ["rg", "grep", "sed", "cat", "find", "ls"] {
            let refusal = workspace
                .run(
                    &[program.to_owned(), String::from("x")],
                    Duration::from_secs(5),
                )
                .err()
                .ok_or_else(|| format!("{program} must be refused"))?;
            assert_eq!(refusal.code().as_str(), "permission.denied");
            assert!(
                refusal.message().contains("REPL-Tools"),
                "{program}: {}",
                refusal.message()
            );
        }
        let script_refusal = workspace
            .bash("/usr/bin/sed -n 1p Cargo.toml", Duration::from_secs(5))
            .err()
            .ok_or("proc.bash must refuse a shell text utility")?;
        assert_eq!(script_refusal.code().as_str(), "permission.denied");
        assert!(script_refusal.message().contains("REPL-Tools"));
        let allowed = workspace.run(
            &[String::from("/bin/echo"), String::from("ok")],
            Duration::from_secs(5),
        )?;
        assert_eq!(allowed["stdout"], "ok\n");
        Ok(())
    }
}
