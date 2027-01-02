//! Gates: one command, its exit code, and what the code means.
//!
//! `SPEC.md` section 12 makes the exit contract part of the design: `0` is a
//! clean tree, `1` is a violation, and `2` is "the gate could not run". A gate
//! that cannot run is never green and a skip is not a pass. [`GateResult`] is
//! that sentence as a type, and [`ProcessRunner`] is the one implementation
//! that turns a child process into it.
//!
//! The queue does not know what a focused gate or the shared gate *is*. A
//! focused gate is the item's acceptance list; the shared gate is
//! `bash scripts/gates/offline.sh`. Both are [`Gate`] values handed in by the
//! coordinator, so the crate never parses an item file or invents a second site
//! for the commands.
//!
//! A gate is a program and an argument vector, never a shell string. A shell
//! line would make quoting a second parser, and an item's command is already
//! the board's data. The program is run in the tree the queue names, with
//! `LC_ALL=C` so a localised diagnostic does not change the artifact.

use std::path::Path;
use std::process::Command;

use crate::replen_merge::error::MergeError;

/// One command a queue runs against a tree.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Gate {
    label: String,
    program: String,
    args: Vec<String>,
}

impl Gate {
    /// A gate named after its program, with no arguments.
    #[must_use]
    pub fn new(program: impl Into<String>) -> Self {
        let program = program.into();
        Self {
            label: program.clone(),
            program,
            args: Vec::new(),
        }
    }

    /// A gate with a name that does not repeat its argument vector.
    #[must_use]
    pub fn labelled(label: impl Into<String>, program: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            program: program.into(),
            args: Vec::new(),
        }
    }

    /// Add arguments, in order.
    #[must_use]
    pub fn with_args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    /// The name the evidence records.
    #[must_use]
    pub fn label(&self) -> &str {
        &self.label
    }

    /// The program to run.
    #[must_use]
    pub fn program(&self) -> &str {
        &self.program
    }

    /// The arguments, in order.
    #[must_use]
    pub fn args(&self) -> &[String] {
        &self.args
    }

    /// The command as one line, for a message or an artifact.
    #[must_use]
    pub fn describe(&self) -> String {
        if self.args.is_empty() {
            return self.program.clone();
        }
        format!("{} {}", self.program, self.args.join(" "))
    }
}

/// What a gate's exit code means.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum GateResult {
    /// Exit `0`: the step passed.
    Green,
    /// A non-zero exit other than `2`: the step found a violation.
    Red,
    /// Exit `2`, a signal, or no process at all: the step did not run.
    CannotRun,
}

impl GateResult {
    /// Read the contract from an exit code.
    ///
    /// `None` is a process killed by a signal: it did not report a verdict, so
    /// it cannot be green. An exit code outside `0`, `1` and `2` is treated as
    /// a violation because the process did run and refused; only `2` is the
    /// declared "cannot run".
    #[must_use]
    pub const fn of(exit: Option<i32>) -> Self {
        match exit {
            Some(0) => Self::Green,
            Some(2) | None => Self::CannotRun,
            Some(_) => Self::Red,
        }
    }

    /// Whether the step passed.
    #[must_use]
    pub const fn is_green(self) -> bool {
        matches!(self, Self::Green)
    }

    /// The word the evidence uses.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Green => "green",
            Self::Red => "red",
            Self::CannotRun => "cannot-run",
        }
    }
}

/// A finished process, without interpreting it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Completed {
    exit: Option<i32>,
    stdout: String,
    stderr: String,
}

impl Completed {
    /// A process that exited with `exit` and wrote these streams.
    #[must_use]
    pub fn new(exit: Option<i32>, stdout: impl Into<String>, stderr: impl Into<String>) -> Self {
        Self {
            exit,
            stdout: stdout.into(),
            stderr: stderr.into(),
        }
    }

    /// A process that exited with `code` and wrote nothing.
    #[must_use]
    pub fn exit(code: i32) -> Self {
        Self::new(Some(code), String::new(), String::new())
    }

    /// The exit code, or `None` when a signal ended the process.
    #[must_use]
    pub const fn code(&self) -> Option<i32> {
        self.exit
    }

    /// What the process wrote to stdout.
    #[must_use]
    pub fn stdout(&self) -> &str {
        &self.stdout
    }

    /// What the process wrote to stderr.
    #[must_use]
    pub fn stderr(&self) -> &str {
        &self.stderr
    }

    /// What the exit code means under the gate contract.
    #[must_use]
    pub const fn result(&self) -> GateResult {
        GateResult::of(self.exit)
    }
}

/// One gate run, in the form the evidence contract records.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct GateRecord {
    /// The gate's label.
    pub gate: String,
    /// The exit code, or `None` for a signal.
    pub exit: Option<i32>,
    /// What the code means.
    pub result: GateResult,
}

impl GateRecord {
    /// Record one run.
    #[must_use]
    pub fn of(gate: &Gate, completed: &Completed) -> Self {
        Self {
            gate: gate.label().to_owned(),
            exit: completed.code(),
            result: completed.result(),
        }
    }

    /// The record of a gate that never started.
    #[must_use]
    pub fn did_not_run(gate: &Gate) -> Self {
        Self {
            gate: gate.label().to_owned(),
            exit: None,
            result: GateResult::CannotRun,
        }
    }
}

/// Runs one gate against one tree.
///
/// The trait exists so the queue's ordering can be tested without spawning
/// processes, and so a future sandbox can run the same gate under a permission
/// grant. The production implementation is [`ProcessRunner`].
pub trait Runner {
    /// Run `gate` in `at`.
    ///
    /// # Errors
    ///
    /// [`MergeError::Process`] when the program could not start. A non-zero
    /// exit is not an error: it is the gate's answer, recorded in [`Completed`].
    fn run(&mut self, at: &Path, gate: &Gate) -> Result<Completed, MergeError>;
}

/// Runs gates as child processes in the tree the queue names.
#[derive(Clone, Copy, Debug, Default)]
pub struct ProcessRunner;

impl Runner for ProcessRunner {
    fn run(&mut self, at: &Path, gate: &Gate) -> Result<Completed, MergeError> {
        let output = Command::new(gate.program())
            .args(gate.args())
            .current_dir(at)
            .env("LC_ALL", "C")
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
            .map_err(|source| MergeError::Process {
                program: gate.program().to_owned(),
                source,
            })?;
        Ok(Completed::new(
            output.status.code(),
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::{Completed, Gate, GateRecord, GateResult, ProcessRunner, Runner};

    #[test]
    fn gate_exit_codes_are_the_contract() {
        assert_eq!(GateResult::of(Some(0)), GateResult::Green);
        assert_eq!(GateResult::of(Some(1)), GateResult::Red);
        assert_eq!(GateResult::of(Some(2)), GateResult::CannotRun);
        assert_eq!(GateResult::of(Some(101)), GateResult::Red);
        assert_eq!(
            GateResult::of(None),
            GateResult::CannotRun,
            "a signal is not a verdict"
        );
        assert!(!GateResult::CannotRun.is_green());
    }

    #[test]
    fn a_record_keeps_the_exit_code_the_evidence_needs() {
        let gate = Gate::labelled("offline", "bash").with_args(["scripts/gates/offline.sh"]);
        let record = GateRecord::of(&gate, &Completed::exit(2));
        assert_eq!(record.gate, "offline");
        assert_eq!(record.exit, Some(2));
        assert_eq!(record.result, GateResult::CannotRun);
        assert_eq!(gate.describe(), "bash scripts/gates/offline.sh");
    }

    #[test]
    fn the_process_runner_observes_a_real_exit() -> Result<(), Box<dyn std::error::Error>> {
        let mut runner = ProcessRunner;
        let at = std::env::current_dir()?;
        let green = runner.run(&at, &Gate::new("true"))?;
        assert_eq!(green.result(), GateResult::Green);
        let red = runner.run(&at, &Gate::labelled("no", "false"))?;
        assert_eq!(red.result(), GateResult::Red);
        Ok(())
    }

    #[test]
    fn a_missing_program_is_cannot_run_not_green() {
        let mut runner = ProcessRunner;
        let at = std::path::Path::new(".");
        let gate = Gate::new("replen-merge-no-such-program");
        assert!(
            runner.run(at, &gate).is_err(),
            "a missing program was reported as a gate result"
        );
    }
}
