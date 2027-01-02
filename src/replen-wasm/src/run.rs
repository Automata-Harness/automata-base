//! The facts one run produces, and the values a guest can be refused with.
//!
//! [`RunReport`] is what the caller records after a component returns. It is a
//! value, not a handle into a live store: the store is dropped when the run
//! ends, and a report that borrowed it would keep the engine alive for a
//! session that is over. A refusal is part of the report because the guest may
//! choose to swallow one, and an operator still needs to see that the host
//! said no.

use core::fmt;
use std::collections::BTreeMap;

use crate::replen_wasm::limits::LimitKind;

/// The severity of one line an addon writes.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum LogLevel {
    /// Development detail.
    Trace,
    /// A step that helps a diagnosis.
    Debug,
    /// An ordinary fact.
    Info,
    /// Something the operator should read.
    Warn,
    /// Something that failed.
    Error,
}

impl LogLevel {
    /// The tag the WIT enum spells.
    #[must_use]
    pub const fn tag(self) -> &'static str {
        match self {
            Self::Trace => "trace",
            Self::Debug => "debug",
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }
}

impl fmt::Display for LogLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.tag())
    }
}

/// One line the addon wrote, attributed to it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct LogRecord {
    /// The severity.
    pub level: LogLevel,
    /// The line.
    pub message: String,
}

/// One event the addon published.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct EventRecord {
    /// The event name.
    pub name: String,
    /// The payload, exactly as the addon passed it.
    pub payload: String,
}

/// Why a granted tool call failed.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ToolFailure {
    /// The machine-readable tag, from `docs/errors.md`.
    pub code: String,
    /// The sentence a human reads.
    pub message: String,
}

/// One tool call the addon made, with its answer.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ToolCallRecord {
    /// The tool the addon named.
    pub tool: String,
    /// The arguments, exactly as the addon passed them.
    pub arguments: String,
    /// The host's answer.
    pub result: Result<String, ToolFailure>,
}

/// A typed refusal handed back to a guest.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Refusal {
    /// The addon does not hold `capability` for this call.
    Denied {
        /// The addon's id.
        addon: String,
        /// The capability tag that was not granted.
        capability: String,
    },
    /// The call would exceed `kind`.
    Limit {
        /// The limit that was exceeded.
        kind: LimitKind,
        /// The measurement, in the limit's own unit.
        detail: String,
    },
    /// The host could not perform the call for another reason.
    Failed {
        /// The machine-readable tag.
        code: String,
        /// The sentence a human reads.
        message: String,
    },
}

impl Refusal {
    /// The `denied` refusal for `addon` and `capability`.
    #[must_use]
    pub fn denied(addon: impl Into<String>, capability: impl Into<String>) -> Self {
        Self::Denied {
            addon: addon.into(),
            capability: capability.into(),
        }
    }

    /// The `limit` refusal for `kind`.
    #[must_use]
    pub fn limit(kind: LimitKind, detail: impl Into<String>) -> Self {
        Self::Limit {
            kind,
            detail: detail.into(),
        }
    }

    /// The `failed` refusal for `code`.
    #[must_use]
    pub fn failed(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Failed {
            code: code.into(),
            message: message.into(),
        }
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Denied { addon, capability } => write!(
                f,
                "addon `{addon}` was denied capability `{capability}`; the grant does not name it"
            ),
            Self::Limit { kind, detail } => {
                write!(f, "the {kind} limit stopped the addon: {detail}")
            }
            Self::Failed { code, message } => write!(f, "{code}: {message}"),
        }
    }
}

/// Why a run was stopped rather than allowed to return.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum FailureKind {
    /// A wasm trap other than a limit.
    Trap,
    /// The component could not be compiled, instantiated, or imports something
    /// this host does not provide.
    Load,
    /// The fuel budget was consumed.
    Fuel,
    /// The memory ceiling was exceeded.
    Memory,
    /// The wall-clock deadline passed.
    WallClock,
    /// The output budget was exceeded.
    OutputSize,
}

impl FailureKind {
    /// The word a report uses.
    #[must_use]
    pub const fn tag(self) -> &'static str {
        match self {
            Self::Trap => "trap",
            Self::Load => "load",
            Self::Fuel => "fuel",
            Self::Memory => "memory",
            Self::WallClock => "wall-clock",
            Self::OutputSize => "output-size",
        }
    }

    /// The failure kind a limit maps to.
    #[must_use]
    pub const fn from_limit(kind: LimitKind) -> Self {
        match kind {
            LimitKind::Fuel => Self::Fuel,
            LimitKind::Memory => Self::Memory,
            LimitKind::WallClock => Self::WallClock,
            LimitKind::OutputSize => Self::OutputSize,
        }
    }
}

impl fmt::Display for FailureKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.tag())
    }
}

/// A stopped run: what stopped it and the message the operator reads.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Failure {
    /// The category.
    pub kind: FailureKind,
    /// The wasmtime message or the host's own sentence.
    pub message: String,
}

impl Failure {
    /// A failure with `kind` and `message`.
    #[must_use]
    pub fn new(kind: FailureKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.kind, self.message)
    }
}

/// What one run produced, whether it finished or was stopped.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct RunReport {
    /// The addon's id.
    pub addon: String,
    /// The answer the addon's export returned, when the world has one.
    pub answer: Option<String>,
    /// The lines it wrote, in call order.
    pub logs: Vec<LogRecord>,
    /// The events it published, in call order.
    pub events: Vec<EventRecord>,
    /// The tool calls it made, in call order.
    pub tool_calls: Vec<ToolCallRecord>,
    /// The render blocks it emitted, in call order.
    pub blocks: Vec<String>,
    /// Its key-value space after the run.
    pub kv: BTreeMap<String, String>,
    /// How many bytes the host counted against the output budget.
    pub output_bytes: usize,
    /// Every refusal the host handed back, including ones the guest swallowed.
    pub refusals: Vec<Refusal>,
}

impl RunReport {
    /// An empty report for `addon`.
    #[must_use]
    pub fn new(addon: impl Into<String>) -> Self {
        Self {
            addon: addon.into(),
            answer: None,
            ..Self::default()
        }
    }
}

/// How a run ended.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum RunStatus {
    /// The component returned `ok`.
    Completed,
    /// The component returned one typed refusal.
    Refused(Refusal),
    /// A limit or a trap stopped the component; it is disabled from now on.
    Disabled(Failure),
}

/// A run's report and the status that belongs with it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct RunResult {
    /// What the run produced.
    pub report: RunReport,
    /// How it ended.
    pub status: RunStatus,
}
