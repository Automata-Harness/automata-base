//! What a session defined, and which of those definitions is worth distilling.
//!
//! # The problem this solves
//!
//! A long session accumulates helpers. The model writes `parse_heading` in cell
//! four, calls it from eleven call sites across three tasks, and then the
//! session ends and the function goes with it: the next session writes it
//! again, or writes a worse one. The fix is not a model call, it is a record.
//! Somebody has to know that the function existed, what it closed over, how many
//! places call it and whether a cell that called it raised - and that somebody
//! is this module, reading the log.
//!
//! # A candidate is derived, not invented
//!
//! [`Definitions::fold`] takes a session's events and produces [`Cell`]s (one
//! per kernel cell the log recorded), [`Callable`]s (one per function those
//! cells defined) and [`Repeat`]s (sources the session ran more than once).
//! Every [`Candidate`] carries a [`Facts`] and a `provenance`: the positions in
//! the log it was drawn from. A later reader can ask "why was this proposed"
//! and get a list of events, not a paragraph of a model's opinion.
//!
//! There is no model call anywhere in this module and no clock: the fold is a
//! function of `&[Event]`, so the same log yields the same records, the same
//! counts and the same scores, twice. `scoring_is_deterministic_twice_over`
//! holds that to two independent folds.
//!
//! # Facts and judgement are two fields, not one
//!
//! "The log shows three call sites for this" is a fact about the log. "This
//! would make a good skill" is a judgement, and a deterministic one, but it is
//! a different kind of statement. [`Facts`] holds only counts and positions, and
//! [`Judgement`] holds only the score, the risk and the recommendation. A
//! reader who distrusts the weights can read the facts and ignore the rest; a
//! reader who wants the ranking does not have to reconstruct it from prose.
//!
//! # A candidate is not a skill
//!
//! Nothing here installs anything. [`Candidate`] is not a [`crate::replen_skills::Skill`], the
//! catalog has no constructor that takes one, and the only way a skill becomes
//! active is a `SKILL.toml` that [`crate::replen_skills::manifest::parse`] accepts. The
//! highest rung this module reaches is a recommendation, because the first
//! activation of a learned skill is a human decision (SPEC.md section 4, rung
//! 5).
//!
//! # What the log does not carry, and is therefore not reported
//!
//! The vocabulary records a cell as a `tool_call.started` with the code that was
//! sent and a `tool_call.finished` with a status and a one-line digest. So:
//!
//! - **No duration.** The finish event has no elapsed time in it. This module
//!   does not carry a field that would always be `None`; the cost of the fold
//!   itself is measured instead ([`Cost`]), because that is the number the log
//!   can actually produce.
//! - **No execution count.** A call site is a syntactic occurrence, not an
//!   execution. `for _ in range(1000): f()` is one `call` node, the log records
//!   the cell that contains it, and so this module reports one call site and
//!   never an execution count it could not measure. A place is a
//!   `(source hash, line)` pair, so a cell the session ran twice - two cell
//!   records, one place - is still one site. The re-run is [`Facts::repeats`], a
//!   separate fact, and `reuse` does not grow with it. That is why the field is
//!   [`Facts::call_sites`] and the accessor is [`Callable::call_sites`]: the
//!   name says which of the two numbers is being reported.
//!   `call_sites_count_a_loop_body_once` holds the limit to a thousand
//!   iterations of one site, and `call_sites_count_a_re_run_cell_once` holds it
//!   to two runs of one cell. A real count needs live instrumentation - the
//!   kernel's runtime emitting `sys.monitoring` call events filtered to cell
//!   code objects - and no payload in `replen-events` carries it.
//! - **No argument or return capture.** A call site is recorded as a cell and a
//!   line. What was passed to it and what came back are not recorded, and there
//!   is no opt-in that could record them, because the log never held them.
//!   `scoring_captures_no_argument_or_return` proves that a value a cell
//!   computed is absent from every record this module produces.
//! - **No live closure.** Free variables are read from the syntax by
//!   `session_source`, not from `getclosurevars`, because the process that could
//!   answer that question is gone. The names are reported; the values are not,
//!   and are not guessed at.
//!
//! # Where the code is
//!
//! Three files, and the split is the shape of the question: this one is the
//! fold and the types it produces, `session_score` is the arithmetic over the
//! counts, and `session_source` is the Python reader. None of the three reads a
//! clock, a file or a socket.
//!
//! # Example
//!
//! ```
//! use replen_base::replen_events::{Actor, EventDraft, Json, Payload, Timestamp};
//! use replen_base::replen_skills::session::{Definitions, Policy};
//! use replen_base::replen_core::RunId;
//!
//! let run = RunId::parse("run_0000000000000000000000000a")?;
//! let code = "def twice(value):\n    return value * 2\n";
//! let arguments = Json::object([("code", Json::text(code))]).to_text();
//! let started = EventDraft::new(
//!     Timestamp::from_millis(1_700_000_000_000),
//!     Actor::Tool { tool: String::from("repl") },
//!     Payload::ToolCallStarted { run, tool: String::from("repl"), arguments },
//! )
//! .at(replen_base::replen_events::Seq::FIRST);
//! let finished = EventDraft::new(
//!     Timestamp::from_millis(1_700_000_000_001),
//!     Actor::Tool { tool: String::from("repl") },
//!     Payload::ToolCallFinished {
//!         run,
//!         tool: String::from("repl"),
//!         ok: true,
//!         summary: String::from("cell-1 ok <no value>"),
//!     },
//! )
//! .at(replen_base::replen_events::Seq::new(2)?);
//!
//! let definitions = Definitions::fold(&[started, finished]);
//! assert_eq!(definitions.callables().len(), 1);
//! assert_eq!(definitions.callables()[0].signature, "(value)");
//! assert_eq!(definitions.callables()[0].effect, replen_base::replen_skills::session::Effect::Pure);
//!
//! let candidates = definitions.candidates(&Policy::default());
//! assert_eq!(candidates[0].subject.name(), "twice");
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crate::replen_core::RunId;
use crate::replen_events::{Event, Json, Payload, Seq, Timestamp};

pub use crate::replen_skills::session_score::{
    Judgement, Policy, Reason, Recommendation, Risk, Weights,
};

use crate::replen_skills::session_source::{CallSite, Parsed};

/// The tool a kernel cell is dispatched under.
///
/// `replen run` registers one tool and this is its name, so a `tool_call` pair with
/// this name is a cell and every other tool call is not. The string is the
/// contract between this module and the run loop; it is spelled once here.
pub const REPL_TOOL: &str = "repl";

/// What one kernel cell did, as far as the log says.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Outcome {
    /// It ran and returned.
    Ok,
    /// It raised. `kind` is the exception class the log named, when it named
    /// one: the message that follows it is dropped, because a message routinely
    /// carries the values the cell was working on.
    Error {
        /// The exception class, when the digest named it.
        kind: Option<String>,
    },
    /// It was interrupted.
    Interrupted,
    /// The log has a start with no finish: the process died inside the cell.
    Unfinished,
    /// The log has a finish whose summary is not a cell digest.
    Unrecorded,
}

/// What a definition does with the world outside its own arguments.
///
/// A classification over the syntax, from a closed vocabulary: it is the rung-3
/// heuristic `SPEC.md` section 4 allows, and it is a reason to look rather than
/// a proof. `session_source` holds the rule, one paragraph each.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Effect {
    /// No host call and no name from outside: arguments in, value out.
    Pure,
    /// No host call, but it reads a name the session bound. It is a closure
    /// over the session, so distilling it means deciding what to pass instead.
    Session,
    /// It calls something that leaves the cell: `open`, `print`, `eval`, or a
    /// method of a module it imported.
    Host,
}

impl Effect {
    /// The class as one word, as the Skills pane prints it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pure => "pure",
            Self::Session => "session",
            Self::Host => "host",
        }
    }
}

/// One kernel cell the log recorded.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Cell {
    /// The `tool_call.started` position, which is also the cell's identity.
    pub seq: Seq,
    /// The time the log recorded for the start.
    pub ts: Timestamp,
    /// The run (task) the cell belongs to.
    pub run: RunId,
    /// The `tool_call.finished` position, when one landed.
    pub finished: Option<Seq>,
    /// The hash of the source, which is how the source is retrieved.
    pub hash: String,
    /// How many lines the source has.
    pub lines: u64,
    /// The modules the cell imported, as written.
    pub imports: Vec<String>,
    /// The functions the cell defined at module level, in source order.
    pub definitions: Vec<String>,
    /// The names the cell bound at module level, sorted.
    pub bound: Vec<String>,
    /// The names this cell bound that an earlier cell had already bound.
    pub rebound: Vec<String>,
    /// How many `ERROR` nodes the parse produced. A cell with errors still
    /// lists the definitions before the break.
    pub syntax_errors: u64,
    /// What it did.
    pub outcome: Outcome,
}

impl Cell {
    /// Whether the cell raised.
    #[must_use]
    pub const fn raised(&self) -> bool {
        matches!(self.outcome, Outcome::Error { .. })
    }
}

/// Where one callable's source sits: the cell's hash and a line range in it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Segment {
    /// The hash of the cell's source, which [`Definitions::source`] resolves.
    pub hash: String,
    /// The first line of the definition inside the cell, 1-based.
    pub first_line: u64,
    /// The last line, 1-based and inclusive.
    pub last_line: u64,
}

/// One cell's record of a call site the log shows.
///
/// A cell the session ran twice produces two of these for one place: the log
/// records the cell, not the source. [`Callable::call_sites`] counts the places
/// and this vector holds the records; the two are deliberately not the same
/// number.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Call {
    /// The cell the call site is in.
    pub cell: Seq,
    /// The run (task) that cell belongs to.
    pub run: RunId,
    /// The hash of that cell's source. Two cells that ran the same source
    /// record the same place, which is what makes a place identifiable without
    /// the cell that happened to run it first.
    pub hash: String,
    /// The line inside the cell, 1-based.
    pub line: u64,
    /// Whether the cell the call is in raised. The log attributes a failure to
    /// a cell, not to a call, so this is not the same fact as "the call raised".
    pub raised: bool,
}

/// One function a session defined, with everything the log says about it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Callable {
    /// The name it was defined under.
    pub name: String,
    /// The parameter list and return annotation, as one line.
    pub signature: String,
    /// The docstring, when the body opened with one.
    pub docstring: Option<String>,
    /// `["x: int", "-> str"]`, in parameter order.
    pub annotations: Vec<String>,
    /// The cell that defined it. A later redefinition is visible in
    /// [`Cell::rebound`] and does not replace this one.
    pub cell: Seq,
    /// Where the source is, so it can be retrieved without a live object.
    pub segment: Segment,
    /// The names the body reads from outside itself, sorted.
    pub free: Vec<String>,
    /// The free names that are themselves definitions of this session.
    pub dependencies: Vec<String>,
    /// The modules the defining cell imported.
    pub imports: Vec<String>,
    /// What it does with the world outside its arguments.
    pub effect: Effect,
    /// One record per cell that contains a call to it, in log order: a cell the
    /// session ran twice appears twice. [`Callable::call_sites`] counts the
    /// places those records name, which is one per `(source hash, line)`.
    pub sites: Vec<Call>,
}

impl Callable {
    /// How many lines the definition spans.
    #[must_use]
    pub const fn lines(&self) -> u64 {
        self.segment
            .last_line
            .saturating_sub(self.segment.first_line)
            .saturating_add(1)
    }

    /// How many places in the source call the function.
    ///
    /// A place is a `(source hash, line)` pair, so the count is a property of
    /// the source and not of how many times a cell ran: `for _ in
    /// range(1000): f()` is one place and a thousand executions, and a cell the
    /// session logged twice names the same place twice and still counts once.
    /// Two calls on one line are one place, because a line is the only position
    /// the fold carries. The log has no execution count to return (see the
    /// module documentation), so the name says which number this is, and
    /// [`Facts::repeats`] carries a re-run on its own.
    #[must_use]
    pub fn call_sites(&self) -> u64 {
        let places: BTreeSet<(&str, u64)> = self
            .sites
            .iter()
            .map(|call| (call.hash.as_str(), call.line))
            .collect();
        places.len() as u64
    }

    /// How many distinct cells contained a call to it.
    ///
    /// This is a count of cell records, so a cell the session ran twice is two
    /// cells here. That is the log's own fact and not the source's: it is what
    /// the `spread` signal asks about, while [`Callable::call_sites`] asks about
    /// places.
    #[must_use]
    pub fn cells(&self) -> u64 {
        let cells: BTreeSet<Seq> = self.sites.iter().map(|call| call.cell).collect();
        cells.len() as u64
    }

    /// How many distinct tasks called it.
    #[must_use]
    pub fn tasks(&self) -> u64 {
        let runs: BTreeSet<RunId> = self.sites.iter().map(|call| call.run).collect();
        runs.len() as u64
    }

    /// How many of those places were in a cell that raised.
    ///
    /// Counted over places, like [`Callable::call_sites`], so it can never
    /// exceed it: a place recorded twice, once in a cell that raised, is one
    /// failed place and not two.
    #[must_use]
    pub fn failures(&self) -> u64 {
        let failed: BTreeSet<(&str, u64)> = self
            .sites
            .iter()
            .filter(|call| call.raised)
            .map(|call| (call.hash.as_str(), call.line))
            .collect();
        failed.len() as u64
    }
}

/// One exact source the session ran more than once.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Repeat {
    /// The hash of the source.
    pub hash: String,
    /// Every cell that ran it, in log order.
    pub cells: Vec<Seq>,
}

impl Repeat {
    /// How many times the session ran it.
    #[must_use]
    pub const fn count(&self) -> u64 {
        self.cells.len() as u64
    }
}

/// What a candidate is about.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Subject {
    /// A callable the session defined, by name.
    Callable(String),
    /// One exact source the session ran more than once, by hash.
    Sequence(String),
}

impl Subject {
    /// The name or hash, which is what a pane prints.
    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            Self::Callable(name) => name,
            Self::Sequence(hash) => hash,
        }
    }
}

/// What the log says about a subject. Counts and positions only.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Facts {
    /// How many places in the source call it. A loop body is one place however
    /// many times it ran, and a cell the session ran twice is one place too.
    pub call_sites: u64,
    /// How many distinct cells contained a call to it.
    pub cells: u64,
    /// How many distinct runs (tasks) those cells belong to.
    pub tasks: u64,
    /// How many of those places were in a cell that raised.
    pub failures: u64,
    /// The first cell that mentioned it: the definition, for a callable.
    pub first: Option<Seq>,
    /// The last cell that mentioned it.
    pub last: Option<Seq>,
    /// How many times the session ran this exact source, for a sequence.
    pub repeats: u64,
}

/// One proposal: a subject, where it came from, what the log says, and what
/// this module makes of it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Candidate {
    /// What is being proposed.
    pub subject: Subject,
    /// Every event this was drawn from, in log order.
    pub provenance: Vec<Seq>,
    /// The counts, which are facts about the log.
    pub facts: Facts,
    /// The score, which is not.
    pub judgement: Judgement,
}

impl Candidate {
    /// One line for a pane or a report.
    #[must_use]
    pub fn line(&self) -> String {
        format!(
            "{} call_sites={} cells={} tasks={} score={} risk={} {}",
            self.subject.name(),
            self.facts.call_sites,
            self.facts.cells,
            self.facts.tasks,
            self.judgement.score,
            self.judgement.risk.as_str(),
            self.judgement.recommendation.as_str(),
        )
    }
}

/// What folding a log cost. Counts, never a clock.
///
/// The instrumentation cost of a session is the cost of reading its log, and
/// the one thing worth measuring there is that a repeated source is parsed
/// once: `parses` never exceeds `sources`, which is what keeps a session that
/// ran the same cell forty times from paying for it forty times.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Cost {
    /// How many kernel cells were folded.
    pub cells: u64,
    /// How many `repl` calls carried no source, and are therefore not cells.
    pub refused: u64,
    /// How many distinct sources there were, by hash.
    pub sources: u64,
    /// How many times the Python parser ran.
    pub parses: u64,
    /// How many source bytes were parsed.
    pub bytes: u64,
    /// How many sources produced no tree at all.
    pub unparsed: u64,
}

/// A session's definitions, folded from its log.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Definitions {
    cells: Vec<Cell>,
    callables: Vec<Callable>,
    repeats: Vec<Repeat>,
    sources: BTreeMap<String, String>,
    cost: Cost,
}

impl Definitions {
    /// Fold a session's events into its cells, callables and repeats.
    ///
    /// This reads the events it is given and nothing else: no clock, no socket,
    /// no model, no filesystem. The same slice yields the same value, which is
    /// the property every count below inherits.
    #[must_use]
    pub fn fold(events: &[Event]) -> Self {
        let mut cells: Vec<Cell> = Vec::new();
        let mut sources: BTreeMap<String, String> = BTreeMap::new();
        let mut parsed: BTreeMap<String, Option<Parsed>> = BTreeMap::new();
        let mut open: BTreeMap<RunId, usize> = BTreeMap::new();
        let mut seen: BTreeMap<String, Seq> = BTreeMap::new();
        let mut cost = Cost::default();

        for event in events {
            match &event.payload {
                Payload::ToolCallStarted {
                    run,
                    tool,
                    arguments,
                } if tool == REPL_TOOL => {
                    let Some(code) = cell_source(arguments) else {
                        cost.refused = cost.refused.saturating_add(1);
                        continue;
                    };
                    let hash = content_hash(&code);
                    if !parsed.contains_key(&hash) {
                        cost.parses = cost.parses.saturating_add(1);
                        cost.bytes = cost.bytes.saturating_add(code.len() as u64);
                        let read = crate::replen_skills::session_source::read(&code);
                        if read.is_none() {
                            cost.unparsed = cost.unparsed.saturating_add(1);
                        }
                        let _ = parsed.insert(hash.clone(), read);
                        let _ = sources.insert(hash.clone(), code.clone());
                    }
                    let read = parsed.get(&hash).and_then(Option::as_ref);
                    let (imports, definitions, bound, syntax_errors) = read.map_or_else(
                        || (Vec::new(), Vec::new(), Vec::new(), 0),
                        |read| {
                            (
                                read.imports.clone(),
                                read.definitions.iter().map(|it| it.name.clone()).collect(),
                                read.bound.clone(),
                                read.syntax_errors,
                            )
                        },
                    );
                    let rebound = bound
                        .iter()
                        .filter(|name| seen.contains_key(*name))
                        .cloned()
                        .collect();
                    for name in &bound {
                        let _ = seen.insert(name.clone(), event.seq);
                    }
                    cells.push(Cell {
                        seq: event.seq,
                        ts: event.ts,
                        run: *run,
                        finished: None,
                        hash,
                        lines: code.lines().count() as u64,
                        imports,
                        definitions,
                        bound,
                        rebound,
                        syntax_errors,
                        outcome: Outcome::Unfinished,
                    });
                    let _ = open.insert(*run, cells.len().saturating_sub(1));
                }
                Payload::ToolCallFinished {
                    run,
                    tool,
                    ok,
                    summary,
                } if tool == REPL_TOOL => {
                    // A finish with no start is not invented into a cell: the
                    // pair is what makes a cell, and half of one is a fact the
                    // log does not have.
                    if let Some(at) = open.remove(run)
                        && let Some(cell) = cells.get_mut(at)
                    {
                        cell.finished = Some(event.seq);
                        let finish = if *ok { FinishOk::Yes } else { FinishOk::No };
                        cell.outcome = outcome_of(summary, finish);
                    }
                }
                _ => {}
            }
        }

        let callables = collect(&cells, &parsed);
        let repeats = repeats_of(&cells);

        cost.cells = cells.len() as u64;
        cost.sources = sources.len() as u64;

        Self {
            cells,
            callables,
            repeats,
            sources,
            cost,
        }
    }

    /// Every cell the log recorded, in log order.
    #[must_use]
    pub fn cells(&self) -> &[Cell] {
        &self.cells
    }

    /// Every callable the session defined, in the order they were defined.
    #[must_use]
    pub fn callables(&self) -> &[Callable] {
        &self.callables
    }

    /// Every source the session ran more than once.
    #[must_use]
    pub fn repeats(&self) -> &[Repeat] {
        &self.repeats
    }

    /// One cell's source, by hash.
    ///
    /// The source is registered when the cell is folded, so a reader never
    /// reaches for a live object: `inspect.getsource` needs the process that
    /// defined the function, and the process is gone.
    #[must_use]
    pub fn source(&self, hash: &str) -> Option<&str> {
        self.sources.get(hash).map(String::as_str)
    }

    /// The source of one definition, cut from its cell by line range.
    #[must_use]
    pub fn source_of(&self, callable: &Callable) -> Option<String> {
        let source = self.source(&callable.segment.hash)?;
        let first = usize::try_from(callable.segment.first_line).ok()?;
        let span = usize::try_from(callable.lines()).ok()?;
        let lines: Vec<&str> = source
            .lines()
            .skip(first.saturating_sub(1))
            .take(span)
            .collect();
        if lines.is_empty() {
            None
        } else {
            Some(lines.join("\n"))
        }
    }

    /// What the fold cost.
    #[must_use]
    pub const fn cost(&self) -> Cost {
        self.cost
    }

    /// Whether the session defined nothing.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.callables.is_empty() && self.repeats.is_empty()
    }

    /// Score every subject against `policy`, best first.
    ///
    /// The order is total and does not depend on discovery order: score
    /// descending, then the subject's name or hash ascending. Two folds of one
    /// log produce the same vector, element for element.
    #[must_use]
    pub fn candidates(&self, policy: &Policy) -> Vec<Candidate> {
        let by_seq: BTreeMap<Seq, &Cell> = self.cells.iter().map(|cell| (cell.seq, cell)).collect();
        let mut candidates: Vec<Candidate> = Vec::new();

        for callable in &self.callables {
            let mut provenance: Vec<Seq> = Vec::new();
            if let Some(cell) = by_seq.get(&callable.cell) {
                provenance.push(cell.seq);
                provenance.extend(cell.finished);
            }
            for call in &callable.sites {
                if let Some(cell) = by_seq.get(&call.cell) {
                    provenance.push(cell.seq);
                    provenance.extend(cell.finished);
                }
            }
            provenance.sort_unstable();
            provenance.dedup();

            let first = callable
                .sites
                .first()
                .map_or(callable.cell, |call| call.cell.min(callable.cell));
            let last = callable
                .sites
                .last()
                .map_or(callable.cell, |call| call.cell.max(callable.cell));
            let facts = Facts {
                call_sites: callable.call_sites(),
                cells: callable.cells(),
                tasks: callable.tasks(),
                failures: callable.failures(),
                first: Some(first),
                last: Some(last),
                repeats: 0,
            };
            let subject = Subject::Callable(callable.name.clone());
            let judgement = policy.judge(&subject, &facts, callable.lines(), Some(callable.effect));
            candidates.push(Candidate {
                subject,
                provenance,
                facts,
                judgement,
            });
        }

        for repeat in &self.repeats {
            let mut provenance: Vec<Seq> = Vec::new();
            let mut runs: BTreeSet<RunId> = BTreeSet::new();
            let mut failures = 0_u64;
            for seq in &repeat.cells {
                let Some(cell) = by_seq.get(seq) else {
                    continue;
                };
                provenance.push(cell.seq);
                provenance.extend(cell.finished);
                let _ = runs.insert(cell.run);
                if cell.raised() {
                    failures = failures.saturating_add(1);
                }
            }
            provenance.sort_unstable();
            provenance.dedup();
            let facts = Facts {
                call_sites: 0,
                cells: repeat.count(),
                tasks: runs.len() as u64,
                failures,
                first: repeat.cells.first().copied(),
                last: repeat.cells.last().copied(),
                repeats: repeat.count(),
            };
            let subject = Subject::Sequence(repeat.hash.clone());
            let judgement = policy.judge(&subject, &facts, 0, None);
            candidates.push(Candidate {
                subject,
                provenance,
                facts,
                judgement,
            });
        }

        candidates.sort_by(|left, right| {
            right
                .judgement
                .score
                .cmp(&left.judgement.score)
                .then_with(|| left.subject.name().cmp(right.subject.name()))
        });
        candidates
    }
}

/// Build the callables, one per name, from the first cell that defined it.
///
/// Every cell that contains a call to a name is recorded, including a cell the
/// session ran twice: the deduplication to places lives in
/// [`Callable::call_sites`], so the cell count stays a fact about the log while
/// the site count stays a fact about the source.
/// Every source the log ran more than once, keyed by its hash.
fn repeats_of(cells: &[Cell]) -> Vec<Repeat> {
    let mut by_hash: BTreeMap<&str, Vec<Seq>> = BTreeMap::new();
    for cell in cells {
        by_hash
            .entry(cell.hash.as_str())
            .or_default()
            .push(cell.seq);
    }
    let mut repeats: Vec<Repeat> = Vec::new();
    for (hash, cells) in by_hash {
        if cells.len() > 1 {
            repeats.push(Repeat {
                hash: hash.to_owned(),
                cells,
            });
        }
    }
    repeats
}

fn collect(cells: &[Cell], parsed: &BTreeMap<String, Option<Parsed>>) -> Vec<Callable> {
    let mut callables: Vec<Callable> = Vec::new();
    let mut index: BTreeMap<String, usize> = BTreeMap::new();

    for cell in cells {
        let Some(read) = parsed.get(&cell.hash).and_then(Option::as_ref) else {
            continue;
        };
        for definition in &read.definitions {
            if index.contains_key(&definition.name) {
                // The first definition is the one proposed; a redefinition is a
                // rebinding, which `Cell::rebound` already reports.
                continue;
            }
            let _ = index.insert(definition.name.clone(), callables.len());
            callables.push(Callable {
                name: definition.name.clone(),
                signature: definition.signature.clone(),
                docstring: definition.docstring.clone(),
                annotations: definition.annotations.clone(),
                cell: cell.seq,
                segment: Segment {
                    hash: cell.hash.clone(),
                    first_line: definition.first_line,
                    last_line: definition.last_line,
                },
                free: definition.free.clone(),
                dependencies: Vec::new(),
                imports: cell.imports.clone(),
                effect: definition.effect,
                sites: Vec::new(),
            });
        }
    }

    for cell in cells {
        let Some(read) = parsed.get(&cell.hash).and_then(Option::as_ref) else {
            continue;
        };
        let raised = cell.raised();
        for CallSite { name, line } in &read.calls {
            let Some(at) = index.get(name) else {
                continue;
            };
            if let Some(callable) = callables.get_mut(*at) {
                callable.sites.push(Call {
                    cell: cell.seq,
                    run: cell.run,
                    hash: cell.hash.clone(),
                    line: *line,
                    raised,
                });
            }
        }
    }

    // A dependency is a free name that is also a definition of this session:
    // the function that would have to travel with this one.
    for callable in &mut callables {
        let mut dependencies: Vec<String> = callable
            .free
            .iter()
            .filter(|name| index.contains_key(*name))
            .cloned()
            .collect();
        dependencies.sort_unstable();
        dependencies.dedup();
        callable.dependencies = dependencies;
    }

    callables
}

/// The source a cell's arguments carried.
fn cell_source(arguments: &str) -> Option<String> {
    let value = Json::parse(arguments).ok()?;
    let code = value.get("code")?.as_text()?;
    if code.trim().is_empty() {
        None
    } else {
        Some(code.to_owned())
    }
}

/// What the finish summary says, with the exception class kept and its message
/// dropped.
#[derive(Clone, Copy)]
enum FinishOk {
    No,
    Yes,
}

fn outcome_of(summary: &str, ok: FinishOk) -> Outcome {
    let mut parts = summary.splitn(3, ' ');
    let _ = parts.next();
    let status = parts.next().unwrap_or_default();
    let rest = parts.next().unwrap_or_default().trim();
    match status {
        "ok" => Outcome::Ok,
        "error" => Outcome::Error {
            kind: exception_kind(rest),
        },
        "interrupted" => Outcome::Interrupted,
        _ if matches!(ok, FinishOk::Yes) => Outcome::Ok,
        _ => Outcome::Unrecorded,
    }
}

/// The exception class at the head of `Kind: message`.
fn exception_kind(rest: &str) -> Option<String> {
    let kind = rest.split(':').next().unwrap_or_default().trim();
    if kind.is_empty() || kind.contains(' ') {
        None
    } else {
        Some(kind.to_owned())
    }
}

/// The content hash of a source.
///
/// `blake3` for the reason the code graph gives: two different sources must not
/// collide, because a collision would merge two definitions into one record and
/// nothing downstream could tell.
fn content_hash(code: &str) -> String {
    blake3::hash(code.as_bytes()).to_hex().to_string()
}

impl fmt::Display for Effect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
#[path = "session_tests.rs"]
mod tests;
