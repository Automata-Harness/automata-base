//! The per-command fold: calls, elapsed time and failures, from the log alone.
//!
//! The fold is one forward pass over a slice of [`Event`]s. It reads no clock:
//! elapsed time is the difference between two recorded `ts` values, so the same
//! log projects to the same numbers however long after the run it is read.
//!
//! The pairing rule is the log's order, not a timestamp search. A
//! `tool_call.started` row opens a measurement keyed by its run and its tool
//! name; the next `tool_call.finished` row with the same key closes it. That is
//! how the run loop writes them - started, then finished, per call - so the
//! pairing is exact for a well-formed log and visibly unknown for a truncated
//! one.
//!
//! A failure is an `error.recorded` row. Its `code` is that row's `code`,
//! verbatim, and it is a `String` that may hold either of two kinds of answer.
//! One kind is an operator spelling the field may carry - such as
//! `agent.retries_exhausted` - which `ErrorCode::parse` answers `None` for the
//! operator vocabulary, because no such name is a row of the closed set. The
//! other is a closed-set code the field may carry just as well, which
//! `ErrorCode::parse` answers `Some` for - `provider.*`, `kernel.*`, `sandbox.*`,
//! `internal.*` and `protocol.*` - because every one of them is a row. Nothing
//! parses the field on its way in or out, so a client branches on the string and
//! assumes neither kind. Its kind is the kind of the `tool_call` row its
//! `causation` names: the log already says which fact caused the error, so this
//! module does not guess by adjacency or by position. An error whose cause is
//! not a command is reported as unattributed rather than dropped, because a
//! failure this projection cannot place is still a failure the session had.
//!
//! # What the tree can produce today
//!
//! Three of the four kinds have **no producer yet**, and saying so is part of
//! the contract rather than a footnote:
//!
//! - **Cell statement** is the only kind a log holds today. Both tool
//!   dispatchers refuse every name but `repl` before they write anything
//!   (`crates/automata-daemon/src/turn.rs`, `crates/automata-cli/src/run.rs`), so every
//!   `tool_call` row this tree writes is a `repl` call.
//! - **Skill invocation.** `skill.call` is a capability reached *inside* a
//!   cell (`ai.skill.call(..)`, `crates/automata-cli/src/capability.rs`), so a
//!   skill invocation today is one cell statement that happens to call one.
//!   The `skill.call` tool name is reserved for the producer that will write
//!   its own row; until then [`CommandKind::classify`]'s arm for it matches
//!   nothing a log contains.
//! - **MCP call.** `crates/automata-mcp` is a client, but `ai.mcp.call` records an
//!   audit line rather than a `tool_call` row, so nothing writes an `mcp.call`
//!   row. The name is reserved for the producer `mcp`'s fold reads, not
//!   observed.
//! - **Tool call** is reachable the moment a second tool is registered; the
//!   dispatchers' refusal of any name but `repl` is what keeps it empty now.
//!
//! Making a skill invocation and an MCP call separately observable is a
//! *producer* change - the events that would carry them - and belongs to the
//! event work beside this projection, not to the fold. This module classifies
//! them because the mapping is the contract a report will read; it does not
//! invent the rows.
//!
//! # Which writer emits which cause
//!
//! Attribution reads `causation`, and the two writers in this tree chain it to
//! the *previous row* rather than to the fact that caused anything
//! (`crates/automata-cli/src/run.rs` sets `cause` from the last receipt;
//! `crates/automata-session/src/session.rs` uses `caused_by(self.cursor)`). For a
//! log written that way, `causation` is adjacency with a different spelling,
//! and the projection is no better than an adjacency scan on it.
//!
//! A **non-chained** cause - an `error.recorded` whose `causation` names a
//! command several rows back - is the shape this module is written for, and
//! `a_failure_follows_a_non_adjacent_cause` pins it. A row may carry it: the
//! store accepts any position as a cause.
//!
//! The daemon's `automata_proto::event::EventEnvelope` carries no `causation` at
//! all, so an error recorded through the daemon is always unattributed. That
//! is a property of the envelope, not of this fold: a client-side log could
//! not attribute a failure even if it wanted to.

use std::collections::{BTreeMap, VecDeque};
use std::fmt;

use automata_core::RunId;
use automata_events::{Event, Payload, Seq};

/// The four kinds of command this projection counts, and never merges.
///
/// They are separate because their costs are not comparable: a cell statement
/// runs in the kernel the session already owns, a skill invocation starts a
/// separate clean room with its own interpreter (`S5.5b`), a tool call may
/// leave the process, and an MCP call leaves the machine. A total across them
/// would be a number about nothing.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum CommandKind {
    /// One `repl` call: the unit the model issues.
    CellStatement,
    /// One `skill.call`: a separate clean room with its own interpreter.
    SkillInvocation,
    /// One call to a tool that is neither the kernel nor a skill nor MCP.
    ToolCall,
    /// One `mcp.call`: a tool on an external MCP server.
    McpCall,
}

impl CommandKind {
    /// The four kinds, in the order a report prints them.
    pub const ALL: [CommandKind; 4] = [
        CommandKind::CellStatement,
        CommandKind::SkillInvocation,
        CommandKind::ToolCall,
        CommandKind::McpCall,
    ];

    /// The one-line wire form.
    #[must_use]
    pub const fn as_wire(self) -> &'static str {
        match self {
            CommandKind::CellStatement => "cell_statement",
            CommandKind::SkillInvocation => "skill_invocation",
            CommandKind::ToolCall => "tool_call",
            CommandKind::McpCall => "mcp_call",
        }
    }

    /// The kind a `tool_call` row's `tool` field names.
    ///
    /// Three names are reserved and the rest is the plain tool kind. `repl` is
    /// the model's one tool and the only one either dispatcher will run; the
    /// other two are reserved for producers not yet written - `skill.call` is
    /// a capability a cell calls today (`crates/automata-cli/src/capability.rs`), so
    /// it arrives as part of a `repl` row, and `mcp.call` has no producer that
    /// writes it while `ai.mcp.call` records an audit line instead. The arms are here because the
    /// mapping is what a report reads once those producers land; they match
    /// nothing in a log this tree writes. A name this build does not reserve is
    /// a tool call, never a fifth kind.
    #[must_use]
    pub fn classify(tool: &str) -> Self {
        match tool {
            "repl" => CommandKind::CellStatement,
            "skill.call" => CommandKind::SkillInvocation,
            "mcp.call" => CommandKind::McpCall,
            _ => CommandKind::ToolCall,
        }
    }

    /// The slot in [`SessionTelemetry`]'s array.
    const fn index(self) -> usize {
        self as usize
    }
}

impl fmt::Display for CommandKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_wire())
    }
}

/// Elapsed time for one command kind, in milliseconds.
///
/// [`Elapsed::Unknown`] is not a zero: it says the log does not hold both ends
/// of at least one call, so a total would be a guess. A kind with no calls at
/// all is [`Elapsed::Known`] zero, because zero calls really did take no time.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Elapsed {
    /// Every call was measured, and this is their sum.
    Known(u64),
    /// At least one call could not be measured, so no sum is reported.
    Unknown,
}

impl Elapsed {
    /// Whether the sum is known.
    #[must_use]
    pub const fn is_known(self) -> bool {
        matches!(self, Elapsed::Known(_))
    }

    /// The sum, when it is known.
    #[must_use]
    pub const fn millis(self) -> Option<u64> {
        match self {
            Elapsed::Known(millis) => Some(millis),
            Elapsed::Unknown => None,
        }
    }
}

impl fmt::Display for Elapsed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Elapsed::Known(millis) => write!(f, "{millis} ms"),
            Elapsed::Unknown => f.write_str("unknown"),
        }
    }
}

/// One failure, as the log recorded it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Failure {
    /// The position of the `error.recorded` row, so the failure names its event.
    pub seq: Seq,
    /// The code the row carries, verbatim: a `String` that may hold either an
    /// operator spelling or a closed-set code.
    ///
    /// Two kinds of answer reach it. `TurnError::code`'s own names are operator
    /// spellings - `agent.retries_exhausted`, `agent.invalid_run`, the ledger's
    /// `zero-reservation`, the `context.*` and compaction spellings - which
    /// `ErrorCode::parse` answers `None` for the operator spellings, because no
    /// such name is a row of the closed set. Everything else is a row: a
    /// `provider.*` code from a provider or transcript failure,
    /// `internal.unexpected` from the daemon's `fail_run`, `protocol.*` from its
    /// `refuse_wake`, and the `kernel.*` or `sandbox.*` a launch refusal
    /// carries. `ErrorCode::parse` answers `Some` for `provider.*`, `kernel.*`,
    /// `sandbox.*`, `internal.*` and `protocol.*`, because every one of them is
    /// a row of `docs/errors.md`.
    ///
    /// Nothing parses the field on its way in or out, so a client branches on
    /// the string and assumes neither kind. `docs/protocol.md`'s
    /// `failures[].code` row and `docs/errors.md`, "Surfaces that are not the
    /// model's", state the same fact.
    pub code: String,
    /// The run of the **command that caused it**, not the run the error row
    /// happens to name.
    ///
    /// The command's row is the one a caller wants to look up, and the two can
    /// disagree: an error written by a supervisor may carry the session's run
    /// or none at all while the command it interrupted names another. When they
    /// differ, the command's run wins and the error row's is not reported - a
    /// mismatch is a log defect to fix at the writer, not two answers to keep.
    /// An unattributed failure has no command to take a run from, so it keeps
    /// the error row's own.
    pub run: Option<RunId>,
}

/// What one command kind did in a session.
///
/// There is deliberately **no `total()`** here or on [`SessionTelemetry`]: the
/// four kinds' costs are not comparable, so a merged number would be a number
/// about nothing. A future surface that wants one has to add it here, in the
/// open, and fail this crate's review rather than invent it in a renderer.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct CommandStats {
    /// Which kind these numbers describe.
    pub kind: CommandKind,
    /// How many `tool_call.started` rows of this kind the log holds.
    pub calls: u64,
    /// How many `tool_call.finished` rows of this kind the log holds.
    pub finished: u64,
    /// The summed elapsed time, or [`Elapsed::Unknown`] when a call is
    /// unmeasurable.
    pub elapsed: Elapsed,
    /// The failures attributed to this kind, in log order.
    pub failures: Vec<Failure>,
}

/// The per-command facts a recorded session implies.
///
/// Every one of [`CommandKind::ALL`] is present, so a caller never has to ask
/// whether a kind is missing: an absent command is a zero here, not an absent
/// entry.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SessionTelemetry {
    commands: [CommandStats; 4],
    unattributed: Vec<Failure>,
}

impl SessionTelemetry {
    /// Fold a recorded log into its per-command facts.
    ///
    /// The slice is read in order and nothing else is consulted. An empty slice
    /// projects to four zeroed kinds and no failures.
    #[must_use]
    pub fn project(events: &[Event]) -> Self {
        let mut builders: [Builder; 4] = std::array::from_fn(|_| Builder::default());
        let commands_by_seq = command_positions(events);
        let mut unattributed = Vec::new();

        for event in events {
            match &event.payload {
                Payload::ToolCallStarted { run, tool, .. } => {
                    let kind = CommandKind::classify(tool);
                    let builder = &mut builders[kind.index()];
                    builder.calls = builder.calls.saturating_add(1);
                    builder
                        .pending
                        .entry((Some(*run), tool.clone()))
                        .or_default()
                        .push_back(event.ts.millis());
                }
                Payload::ToolCallFinished { run, tool, .. } => {
                    let kind = CommandKind::classify(tool);
                    let builder = &mut builders[kind.index()];
                    builder.finished = builder.finished.saturating_add(1);
                    builder.close(&(Some(*run), tool.clone()), event.ts.millis());
                }
                Payload::ErrorRecorded { run, code, .. } => {
                    let cause = event
                        .causation
                        .and_then(|cause| commands_by_seq.get(&cause));
                    let failure = Failure {
                        seq: event.seq,
                        code: code.clone(),
                        run: cause.map_or(*run, |(_, run)| *run),
                    };
                    match cause {
                        Some((kind, _)) => builders[kind.index()].failures.push(failure),
                        None => unattributed.push(failure),
                    }
                }
                _ => {}
            }
        }

        // Destructured rather than indexed: `finish` consumes its builder, and
        // the four slots are exactly `CommandKind::ALL`.
        let [cell, skill, tool, mcp] = builders;
        let commands = [
            cell.finish(CommandKind::CellStatement),
            skill.finish(CommandKind::SkillInvocation),
            tool.finish(CommandKind::ToolCall),
            mcp.finish(CommandKind::McpCall),
        ];
        Self {
            commands,
            unattributed,
        }
    }

    /// The facts for one kind.
    ///
    /// Every kind is present, so this cannot fail and returns a reference
    /// rather than an `Option`.
    #[must_use]
    pub fn command(&self, kind: CommandKind) -> &CommandStats {
        &self.commands[kind.index()]
    }

    /// All four kinds, in [`CommandKind::ALL`] order.
    #[must_use]
    pub fn commands(&self) -> &[CommandStats; 4] {
        &self.commands
    }

    /// Failures the log recorded against no command.
    ///
    /// An `error.recorded` whose `causation` names no `tool_call` row is still
    /// a failure the session had; it is reported here rather than attributed to
    /// a kind the log never named.
    #[must_use]
    pub fn unattributed(&self) -> &[Failure] {
        &self.unattributed
    }
}

/// What every `tool_call` row says, by position, so an error's cause can be
/// resolved without a second search.
///
/// The run comes from the command's own row: that is the run the failure
/// belongs to, and the error row's `run` is not consulted for it.
fn command_positions(events: &[Event]) -> BTreeMap<Seq, (CommandKind, Option<RunId>)> {
    let mut positions = BTreeMap::new();
    for event in events {
        let (kind, run) = match &event.payload {
            Payload::ToolCallStarted { tool, run, .. }
            | Payload::ToolCallFinished { tool, run, .. } => {
                (CommandKind::classify(tool), Some(*run))
            }
            _ => continue,
        };
        positions.insert(event.seq, (kind, run));
    }
    positions
}

/// The measurement key: one command is one run and one tool name.
type CallKey = (Option<RunId>, String);

/// The mutable fold for one kind, turned into a [`CommandStats`] at the end.
#[derive(Default)]
struct Builder {
    calls: u64,
    finished: u64,
    elapsed_millis: u64,
    elapsed_unknown: bool,
    failures: Vec<Failure>,
    pending: BTreeMap<CallKey, VecDeque<i64>>,
}

impl Builder {
    /// Close the oldest open measurement for `key`, if there is one.
    ///
    /// A finish with no matching start, a start that is never closed, and a
    /// pair whose finish precedes its start all make the elapsed total
    /// unknown: none of the three is a zero.
    fn close(&mut self, key: &CallKey, finished_at: i64) {
        let Some(queue) = self.pending.get_mut(key) else {
            self.elapsed_unknown = true;
            return;
        };
        let Some(started_at) = queue.pop_front() else {
            self.elapsed_unknown = true;
            return;
        };
        match finished_at.checked_sub(started_at) {
            Some(delta) if delta >= 0 => {
                self.elapsed_millis = self
                    .elapsed_millis
                    .saturating_add(u64::try_from(delta).unwrap_or_default());
            }
            _ => self.elapsed_unknown = true,
        }
    }

    /// Freeze the fold, with a start that was never closed counted as unknown.
    fn finish(self, kind: CommandKind) -> CommandStats {
        let unclosed = self.pending.values().any(|queue| !queue.is_empty());
        let elapsed = if self.elapsed_unknown || unclosed {
            Elapsed::Unknown
        } else {
            Elapsed::Known(self.elapsed_millis)
        };
        CommandStats {
            kind,
            calls: self.calls,
            finished: self.finished,
            elapsed,
            failures: self.failures,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    /// One place the tree states what `error.recorded`'s `code` is, pinned to
    /// the exact text it is committed with.
    ///
    /// The comparison is an **equality**, not a search for forbidden words.
    /// Five rounds of word lists each produced a falsehood the next phrasing
    /// carried past them - a both-kinds sentence that then denies one kind, a
    /// hedge the list did not spell, a denial carried by a verb, a definition
    /// that relocates a kind, the no-parse fact flipped - and every one was the
    /// same defect: a claim nobody pictured. A pinned sentence has no phrasing
    /// left to defeat it, because the test does not read the sentence at all.
    ///
    /// The trade is deliberate: an edit here has to update `expected`, in the
    /// open, and say why. The claim these sites carry - the wire field may hold
    /// either vocabulary, and a client branches on the string - should not be
    /// reworded casually, and the friction is the guard working.
    struct Site {
        /// The site, named the way a reader looks for it.
        name: &'static str,
        /// The file, from this crate's root.
        file: &'static [&'static str],
        /// How the site's text is cut out of its file.
        cut: fn(&str, &str) -> String,
        /// The committed text, byte for byte.
        expected: &'static str,
    }

    /// The four sites, and the text each one is pinned to.
    ///
    /// `projection.rs` states the claim in two places - the module doc and
    /// `Failure::code`'s own block - so its expected text is both, in the order
    /// a reader meets them and separated by the blank line that divides them: a
    /// claim corrected in one and left in the other is a reader told two
    /// things.
    ///
    /// Every property the earlier rounds argued for is inside these strings
    /// rather than beside them: the field is a `String`, the enumeration names
    /// all six closed-set items plus `compaction`, `error.rs` names all five
    /// families, the pointer says `unvalidated`, and the doc-only decision
    /// carries its alternative. Changing any of it is a change to a pinned
    /// sentence, which is the point.
    const SITES: [Site; 4] = [
        Site {
            name: "`docs/protocol.md`'s `Session statistics` section",
            file: &["..", "..", "docs", "protocol.md"],
            cut: statistics,
            expected: r#"## Session statistics

A session measures itself from its own log: the per-command facts are a
projection over the events already written, not a second store and not a
metrics sidecar. `crates/automata-telemetry` holds the fold
(`SessionTelemetry::project`), and it reads no clock, so a recorded log
projects to the same numbers however long after the run it is read.

Four command kinds are counted **apart**, because their costs are not
comparable: `cell_statement` (one `repl` call, the unit the model issues),
`skill_invocation` (a `skill.call`, a separate clean room with its own
interpreter - `S5.5b`), `tool_call` (any other tool name) and `mcp_call` (an
`mcp.call`).

**There is no total across the four, and no surface may print one.** The
projection has no `total()`, and that absence is the contract: a renderer that
adds a `commands` line is adding a number the crate refused to compute, and a
command that starts a process and one that does not are not the same
measurement.

### Only one kind has a producer today

The four kinds are the mapping a report reads, not four rows today's log
contains:

- **`cell_statement` is the only kind this tree writes.** Both tool
  dispatchers refuse every name but `repl` before they emit anything
  (`crates/automata-daemon/src/turn.rs`, `crates/automata-cli/src/run.rs`), so every
  `tool_call` row in a log is a `repl` call.
- **`skill_invocation`.** `skill.call` is a capability reached *inside* a cell
  (`ai.skill.call(..)`, `crates/automata-cli/src/capability.rs`), so **a skill
  invocation today is one `cell_statement`** that happens to call one. The
  `skill.call` name is reserved for the producer that will write its own row.
- **`mcp_call`.** `crates/automata-mcp` is a client now, but nothing writes an
  `mcp.call` *event*: `ai.mcp.call` records an audit line
  (`crates/automata-tools/src/mcp.rs`), not a `tool_call` row, and both dispatchers
  still refuse every tool name but `repl`. The name is reserved for the
  producer whose fold `H9.2d` wrote, and no log this build writes carries one.
- **`tool_call`** becomes reachable when a second tool is registered; the
  dispatchers' refusal of any name but `repl` is what keeps it empty now.

Giving a skill invocation or an MCP call its own row is a **producer** change -
an event that carries it - and belongs to the event work beside this
projection, not to the fold. The projection does not invent rows.

| Field | Derived from |
|---|---|
| `calls` | the `tool_call.started` rows of that kind |
| `finished` | the `tool_call.finished` rows of that kind |
| `elapsed` | the `ts` delta between a `tool_call.started` row and the `tool_call.finished` row that closes it |
| `failures[].code` | the `error.recorded` row's `code`, verbatim: a `String` that may hold an operator spelling or a closed-set code |
| `failures[].seq` | the position of that `error.recorded` row |
| `failures[].run` | the `run` of the command that caused it, not the error row's own |

A command is paired with its finish in log order, by run and tool name: the
run loop writes the two rows adjacent, one pair per call. `elapsed` is
`known`, with the sum, only when every call of that kind was paired. A
`tool_call.started` with no finish, a finish with no start, and a pair whose
finish precedes its start are each `unknown`: a missing measurement is never
reported as `0`. A kind the log never mentions is `0` calls and `0` elapsed,
which is a real zero.

A failure is attributed to the kind of the `tool_call` row its `causation`
names, and its `run` is taken from that row: an error row that names another
run (or none) is a log defect, and the command's run is the one a caller looks
up. An `error.recorded` whose cause is not a command - a provider timeout, say
- is reported as **unattributed** rather than assigned to a kind the log never
named.

**Attribution is only as good as the cause.** Both writers in this tree chain
`causation` to the *previous row* (`crates/automata-cli/src/run.rs`,
`crates/automata-session/src/session.rs`), so for their logs `causation` is
adjacency spelled differently. A **non-chained** cause - an `error.recorded`
whose cause is a command several rows back, with unrelated events between -
is what the fold is written for, and the store accepts any position as a
cause. The daemon's `EventEnvelope` carries **no** `causation` field, so an
error recorded through the daemon is always unattributed.

**`failures[].code` is a `String` that may hold either vocabulary, and a client
branches on the string.** The projection copies the row's `code` verbatim, and
the daemon's three producers fill `error.recorded` with two kinds of answer:

- **An operator spelling** that `error.recorded` may carry, which
  `ErrorCode::parse` answers `None` for the operator vocabulary, because none
  of these names is a row of the closed set: `TurnError::code`'s own
  (`agent.retries_exhausted`, `agent.invalid_run`), the ledger's spellings
  (`zero-reservation` and its siblings), and the context and compaction family
  (`context.zero_budget`, `context.does_not_fit`, `context.cannot_make_room` and
  the rest).
- **A closed-set code** that `error.recorded` may carry, which
  `ErrorCode::parse` answers `Some` for - `provider.*`, `kernel.*`, `sandbox.*`,
  `internal.*` and `protocol.*` - because every one of them is a row of
  `docs/errors.md`: the `provider.*` family a provider or transcript failure
  answers, `internal.unexpected` and a launch refusal's `kernel.*` or
  `sandbox.*` from the daemon's `fail_run`, and the `protocol.*` spellings
  `refuse_wake` answers.

Nothing parses `failures[].code` on its way in or out, so neither the operator
spelling nor the closed-set code a run may emit is the contract: a client
branches on the string, or on the spellings this document names, and treats an
unknown one as unknown. `ErrorCode::parse(failure.code)` asks about one of the
two kinds only, so `ErrorCode::parse(failure.code).unwrap()` panics on the first
exhausted retry, and `is_none()` does not mean "this is not a code".

**The decision is doc-only: the field stays a string.** The other answer is a
wire change - a field carrying an `ErrorCode` plus a second member for the
operator spelling, so a client could branch on the closed-set half. It moves
`ErrorRecorded.code` in `automata-events`, `Failure.code` in `automata-telemetry` and the
conformance fixture in `integration/ai-manager/`, and it is a producer change
with its own item. Until that lands, this document records what the wire
carries rather than leaving a reader to infer a type the field does not have.
`docs/errors.md`, "Surfaces that are not the model's", owns the closed set's
membership and the spellings it does not hold.

"#,
        },
        Site {
            name: "`projection.rs`'s module doc and `Failure::code`",
            file: &["src", "projection.rs"],
            cut: projection_claim,
            expected: r#"The per-command fold: calls, elapsed time and failures, from the log alone.

The fold is one forward pass over a slice of [`Event`]s. It reads no clock:
elapsed time is the difference between two recorded `ts` values, so the same
log projects to the same numbers however long after the run it is read.

The pairing rule is the log's order, not a timestamp search. A
`tool_call.started` row opens a measurement keyed by its run and its tool
name; the next `tool_call.finished` row with the same key closes it. That is
how the run loop writes them - started, then finished, per call - so the
pairing is exact for a well-formed log and visibly unknown for a truncated
one.

A failure is an `error.recorded` row. Its `code` is that row's `code`,
verbatim, and it is a `String` that may hold either of two kinds of answer.
One kind is an operator spelling the field may carry - such as
`agent.retries_exhausted` - which `ErrorCode::parse` answers `None` for the
operator vocabulary, because no such name is a row of the closed set. The
other is a closed-set code the field may carry just as well, which
`ErrorCode::parse` answers `Some` for - `provider.*`, `kernel.*`, `sandbox.*`,
`internal.*` and `protocol.*` - because every one of them is a row. Nothing
parses the field on its way in or out, so a client branches on the string and
assumes neither kind. Its kind is the kind of the `tool_call` row its
`causation` names: the log already says which fact caused the error, so this
module does not guess by adjacency or by position. An error whose cause is
not a command is reported as unattributed rather than dropped, because a
failure this projection cannot place is still a failure the session had.

# What the tree can produce today

Three of the four kinds have **no producer yet**, and saying so is part of
the contract rather than a footnote:

- **Cell statement** is the only kind a log holds today. Both tool
  dispatchers refuse every name but `repl` before they write anything
  (`crates/automata-daemon/src/turn.rs`, `crates/automata-cli/src/run.rs`), so every
  `tool_call` row this tree writes is a `repl` call.
- **Skill invocation.** `skill.call` is a capability reached *inside* a
  cell (`ai.skill.call(..)`, `crates/automata-cli/src/capability.rs`), so a
  skill invocation today is one cell statement that happens to call one.
  The `skill.call` tool name is reserved for the producer that will write
  its own row; until then [`CommandKind::classify`]'s arm for it matches
  nothing a log contains.
- **MCP call.** `crates/automata-mcp` is a client, but `ai.mcp.call` records an
  audit line rather than a `tool_call` row, so nothing writes an `mcp.call`
  row. The name is reserved for the producer `mcp`'s fold reads, not
  observed.
- **Tool call** is reachable the moment a second tool is registered; the
  dispatchers' refusal of any name but `repl` is what keeps it empty now.

Making a skill invocation and an MCP call separately observable is a
*producer* change - the events that would carry them - and belongs to the
event work beside this projection, not to the fold. This module classifies
them because the mapping is the contract a report will read; it does not
invent the rows.

# Which writer emits which cause

Attribution reads `causation`, and the two writers in this tree chain it to
the *previous row* rather than to the fact that caused anything
(`crates/automata-cli/src/run.rs` sets `cause` from the last receipt;
`crates/automata-session/src/session.rs` uses `caused_by(self.cursor)`). For a
log written that way, `causation` is adjacency with a different spelling,
and the projection is no better than an adjacency scan on it.

A **non-chained** cause - an `error.recorded` whose `causation` names a
command several rows back - is the shape this module is written for, and
`a_failure_follows_a_non_adjacent_cause` pins it. A row may carry it: the
store accepts any position as a cause.

The daemon's `automata_proto::event::EventEnvelope` carries no `causation` at
all, so an error recorded through the daemon is always unattributed. That
is a property of the envelope, not of this fold: a client-side log could
not attribute a failure even if it wanted to.

The code the row carries, verbatim: a `String` that may hold either an
operator spelling or a closed-set code.

Two kinds of answer reach it. `TurnError::code`'s own names are operator
spellings - `agent.retries_exhausted`, `agent.invalid_run`, the ledger's
`zero-reservation`, the `context.*` and compaction spellings - which
`ErrorCode::parse` answers `None` for the operator spellings, because no
such name is a row of the closed set. Everything else is a row: a
`provider.*` code from a provider or transcript failure,
`internal.unexpected` from the daemon's `fail_run`, `protocol.*` from its
`refuse_wake`, and the `kernel.*` or `sandbox.*` a launch refusal
carries. `ErrorCode::parse` answers `Some` for `provider.*`, `kernel.*`,
`sandbox.*`, `internal.*` and `protocol.*`, because every one of them is
a row of `docs/errors.md`.

Nothing parses the field on its way in or out, so a client branches on
the string and assumes neither kind. `docs/protocol.md`'s
`failures[].code` row and `docs/errors.md`, "Surfaces that are not the
model's", state the same fact."#,
        },
        Site {
            name: "`Payload::ErrorRecorded::code`'s doc",
            file: &["..", "automata-events", "src", "payload.rs"],
            cut: payload_code,
            expected: r#"The failure's own spelling, exactly as the failure answered it.

A `String` that may hold either of two kinds of answer, and a client
branches on the string rather than assuming either. One is operator
vocabulary the field may carry - `agent.retries_exhausted`, the
ledger's `zero-reservation` - which `ErrorCode::parse` answers `None`
for the operator spellings, because no such name is a row of the
closed set. The other is a closed-set code the field may carry too,
which `ErrorCode::parse` answers `Some` for - `provider.*`,
`kernel.*`, `sandbox.*`, `internal.*` and `protocol.*` - because the
daemon's `fail_run` and `refuse_wake` publish rows outright. Nothing
validates this field on its way in or out. `docs/protocol.md`'s
`failures[].code` row and `docs/errors.md`, "Surfaces that are not
the model's", say the same."#,
        },
        Site {
            name: "`TurnError::code`'s doc",
            file: &["..", "automata-agent", "src", "error.rs"],
            cut: turn_error_code,
            expected: r#"The dotted name a report and a log line agree on.

A name that may be one of two kinds of answer, and the wire field it
fills is a `String`, so a caller branches on the spelling rather than on
a type. One kind is a closed-set code the field may carry: a provider or
transcript failure answers a `provider.*` code, and `ErrorCode::parse`
answers `Some` for `provider.*`, `kernel.*`, `sandbox.*`, `internal.*`
and `protocol.*`, because every one of them is a row of the closed set.
The other is operator vocabulary the field may carry just as well -
`agent.retries_exhausted`, `agent.invalid_run`, the ledger's
`zero-reservation`, the `context.*` and compaction spellings - which
`ErrorCode::parse` answers `None` for the operator spellings, because no
such name is a row of the closed set. So this is not an
[`ErrorCode`](automata_errors::ErrorCode), and it reaches `error.recorded`
**unvalidated**: the wire field is a `String` nothing parses, and
`docs/errors.md`, "Surfaces that are not the model's", says why it stays
one."#,
        },
    ];

    /// One file of this repository, read from the crate root.
    fn read(relative: &[&str]) -> String {
        let path = relative
            .iter()
            .fold(PathBuf::from(env!("CARGO_MANIFEST_DIR")), |path, part| {
                path.join(part)
            });
        fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("{} should read: {error}", path.display()))
    }

    /// Assert that `actual` is `expected`, byte for byte.
    ///
    /// A failure names the site, the first differing position and the text on
    /// either side of it, so a reader who did not mean to touch the claim can
    /// see what they changed.
    fn assert_pinned(site: &str, expected: &str, actual: &str) {
        if expected == actual {
            return;
        }
        let mut characters = 0;
        let mut at = 0;
        for (want, got) in expected.chars().zip(actual.chars()) {
            if want != got {
                break;
            }
            characters += 1;
            at += want.len_utf8();
        }
        let line = 1 + actual[..at].matches('\n').count();
        let column = 1 + actual[..at].rsplit('\n').next().map_or(0, str::len);
        panic!(
            "{site} is not the text it is pinned to: the first difference is at line \
             {line}, column {column} (character {characters}). The pinned text has {:?}; \
             the site has {:?}. This text is pinned verbatim, so an edit to it is an edit \
             to the expected string - on purpose, or not at all.",
            window(expected, at),
            window(actual, at),
        );
    }

    /// The next few characters of `text` from `at`, for a failure message.
    fn window(text: &str, at: usize) -> String {
        const WINDOW: usize = 48;
        match text.get(at..) {
            Some(rest) if !rest.is_empty() => rest.chars().take(WINDOW).collect(),
            _ => String::from("<end of text>"),
        }
    }

    /// The doc comment above the first line that is `marker`, on its own lines.
    ///
    /// The `///` and the indentation before it are not part of the sentence;
    /// the line breaks are, because a re-wrap is a reworded text and updates
    /// the pin like any other edit.
    fn doc_block(site: &str, source: &str, marker: &str) -> String {
        let mut lines: Vec<&str> = Vec::new();
        for line in source.lines() {
            if line.trim() == marker {
                return joined(&lines);
            }
            let trimmed = line.trim_start();
            if let Some(text) = trimmed.strip_prefix("///") {
                lines.push(text);
            } else if !(trimmed.starts_with("#[") || trimmed.is_empty()) {
                lines.clear();
            }
        }
        panic!("{site} has no line that is `{marker}`")
    }

    /// Doc-comment lines, with the one space after the marker removed and the
    /// line breaks kept.
    fn joined(lines: &[&str]) -> String {
        lines
            .iter()
            .map(|line| line.strip_prefix(' ').unwrap_or(line))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The module doc: the leading `//!` block, on its own lines.
    fn module_doc(site: &str, source: &str) -> String {
        let mut lines: Vec<&str> = Vec::new();
        for line in source.lines() {
            let trimmed = line.trim_start();
            if let Some(text) = trimmed.strip_prefix("//!") {
                lines.push(text);
            } else if !trimmed.is_empty() {
                break;
            }
        }
        assert!(!lines.is_empty(), "{site} has no module doc");
        joined(&lines)
    }

    /// `docs/protocol.md`'s `Session statistics` section, from its heading to
    /// the subsection that describes a different row.
    ///
    /// The `### The namespace delta` subsection is about another event, so it
    /// is not this site. Everything the section says about the recorded
    /// per-command facts - the table row, the claim, the enumeration and the
    /// decision - is inside the pinned text.
    fn statistics(site: &str, document: &str) -> String {
        let start = document
            .find("## Session statistics")
            .unwrap_or_else(|| panic!("{site} has no `## Session statistics` heading"));
        let rest = &document[start..];
        let end = rest
            .find("### The namespace delta")
            .unwrap_or_else(|| panic!("{site} has no `### The namespace delta` heading"));
        rest[..end].to_owned()
    }

    /// `projection.rs`'s two blocks, in the order a reader meets them.
    fn projection_claim(site: &str, source: &str) -> String {
        format!(
            "{}\n\n{}",
            module_doc(site, source),
            doc_block(site, source, "pub code: String,")
        )
    }

    /// `Payload::ErrorRecorded::code`'s block, anchored inside the variant.
    fn payload_code(site: &str, source: &str) -> String {
        let start = source
            .find("ErrorRecorded {")
            .unwrap_or_else(|| panic!("{site} has no `ErrorRecorded {{` variant"));
        doc_block(site, &source[start..], "code: String,")
    }

    /// `TurnError::code`'s block.
    fn turn_error_code(site: &str, source: &str) -> String {
        doc_block(site, source, "pub fn code(&self) -> &str {")
    }

    #[test]
    fn every_site_states_the_recorded_code_is_either_kind_verbatim() {
        // The whole guard: each site's committed text is compared to the text
        // it is pinned to, and any difference - a character, a re-wrap, a
        // sentence replaced by a plausible falsehood - is a failure that names
        // the site. Nothing here interprets the prose, so there is no phrasing
        // left to defeat it.
        for site in SITES {
            let source = read(site.file);
            let actual = (site.cut)(site.name, &source);
            assert_pinned(site.name, site.expected, &actual);
        }
    }
}
