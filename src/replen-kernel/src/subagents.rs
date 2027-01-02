//! The subagent table: one row per child run, and the `delegate` fact it states.
//!
//! `P1.8e`'s rail draws a `delegate` display fact - a role, a state, a model, an
//! elapsed time, a token count and a cost per child run - and nothing in this
//! tree published one. This module is the producer's table. It is the one
//! registry of live children: the delegate runtime inserts a row when it starts
//! a run, moves the row's state as the child reports, completes it and removes
//! it on exit, and the daemon publishes the fact the table states.
//!
//! # Why the table is here and not in `replen-delegates`
//!
//! The row is presentation data, and this crate already owns the display
//! channel ([`crate::replen_kernel::display`]): a fact is a kind and the members it documents,
//! and the table's whole job is to build one. The two callers do not share a
//! crate otherwise - `replen-delegates` starts the child and the daemon records the
//! fact - and both already depend on this one, so a type here is a type neither
//! of them has to reach across the tree to name. A table in `replen-delegates`
//! could not be published by the daemon at all, which is the state `A6.27`
//! exists to end.
//!
//! # What the fact carries, and what it may not
//!
//! One row per child run, bounded by [`MAX_ROWS`], and `hidden` says how many
//! rows the bound (or the frame's size) left out - so a bounded fact never
//! reads as a complete one. The members are the ones `docs/protocol.md` names
//! for the kind, and every one of them is spelled by the runtime: this table
//! formats nothing and computes no cost. A member absent from a row is absent
//! from the fact, and the client draws `-`; writing `unknown` here would be the
//! producer inventing a word for a fact it does not have.
//!
//! # The states, and why they are a closed set
//!
//! [`State`] is the machine a delegate run moves through ([`MACHINE`]: queued,
//! planning, acting, reviewing, done) plus the three words a run can be in
//! without being on that path - idle, waiting, failed. A state the client draws
//! is a state this enum names; a free string would let a producer's typo become
//! a state nobody ever matches.

use std::collections::BTreeSet;

use crate::replen_core::SessionId;
use serde_json::{Map, Value};

use crate::replen_kernel::display::DisplayFact;

/// The most rows one `delegate` fact carries.
///
/// The wave cap is eight lanes and the daemon's `max_subagents` bounds the
/// concurrent children below it; sixteen leaves room for the runs that finished
/// and have not been reaped beside the ones that are live. The number is a
/// bound on one frame, not a policy: past it the rows are counted in `hidden`,
/// because a fact that grew with the run would be the largest frame on the
/// wire.
pub const MAX_ROWS: usize = 16;

/// The display kind the table's fact carries.
pub const KIND: &str = "delegate";

/// One state a delegate run can report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum State {
    /// Admitted, and no child action has started.
    Queued,
    /// The child is planning its work.
    Planning,
    /// The child is acting: a tool call or a cell is in flight.
    Acting,
    /// The child is reviewing what it produced.
    Reviewing,
    /// The child finished its brief.
    Done,
    /// The child exists and has no work in flight.
    Idle,
    /// The child is blocked on something it waits for.
    Waiting,
    /// The child ended without finishing its brief.
    Failed,
}

/// The five states a delegate run moves through, in order.
pub const MACHINE: [State; 5] = [
    State::Queued,
    State::Planning,
    State::Acting,
    State::Reviewing,
    State::Done,
];

impl State {
    /// Every state, in the order [`State`] declares them.
    pub const ALL: [Self; 8] = [
        Self::Queued,
        Self::Planning,
        Self::Acting,
        Self::Reviewing,
        Self::Done,
        Self::Idle,
        Self::Waiting,
        Self::Failed,
    ];

    /// The frame spelling, which is the client's word.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Planning => "planning",
            Self::Acting => "acting",
            Self::Reviewing => "reviewing",
            Self::Done => "done",
            Self::Idle => "idle",
            Self::Waiting => "waiting",
            Self::Failed => "failed",
        }
    }

    /// Whether the state is one a live run can be in.
    ///
    /// `done`, `idle` and `failed` are not: a run that finished, a run with
    /// nothing in flight and a run that ended badly are all past the path.
    ///
    /// This is the definition, and the client keeps its own copy of the three
    /// words (`crates/replen-tui/src/rail.rs`, the compact `running` count) because
    /// `replen-tui` does not link this crate. The two say the same thing; a state
    /// added here that is not live has to be added there too, and the test
    /// `every_state_has_one_word_and_the_machine_is_a_subset` pins this side.
    #[must_use]
    pub const fn is_live(self) -> bool {
        !matches!(self, Self::Done | Self::Idle | Self::Failed)
    }
}

/// One row of a delegate fact: what the runtime knows about one child run.
///
/// Only the role and the state are required. The model is the dispatch's and
/// arrives with the spawn, or through [`SubagentTable::describe`] when the
/// routing answers after the child exists; the elapsed time, the tokens and the
/// cost are the child's own and exist only once it has spent them. So an absent
/// member is the ordinary case, and it travels absent rather than as a word this
/// producer would have to invent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// The subagent's role.
    pub role: String,
    /// The state it is in.
    pub state: State,
    /// The model it runs on, when routing named one.
    pub model: Option<String>,
    /// Its elapsed wall time, as the runtime spells it.
    pub elapsed: Option<String>,
    /// Its own token count, as the runtime spells it.
    pub tokens: Option<String>,
    /// Its cost, as the runtime spells it - `unknown` when the ledger has no
    /// price, never `0`.
    pub cost: Option<String>,
    /// The lane it runs in, when the runtime named one.
    pub lane: Option<String>,
    /// Its transcript handle or path, when the runtime named one.
    pub transcript: Option<String>,
    /// The task brief the child was given.
    pub task: Option<String>,
    /// The child's bounded result summary, when it finished.
    pub summary: Option<String>,
    /// The child's typed failure message, when it failed.
    pub error: Option<String>,
}

impl Row {
    /// A row for a child that was just admitted.
    #[must_use]
    pub fn new(role: impl Into<String>) -> Self {
        Self {
            role: role.into(),
            state: State::Queued,
            model: None,
            elapsed: None,
            tokens: None,
            cost: None,
            lane: None,
            transcript: None,
            task: None,
            summary: None,
            error: None,
        }
    }

    /// The row as one `agents` entry.
    fn data(&self) -> Map<String, Value> {
        let mut data = Map::new();
        data.insert("role".to_owned(), Value::String(self.role.clone()));
        data.insert(
            "state".to_owned(),
            Value::String(self.state.as_str().to_owned()),
        );
        for (name, member) in [
            ("model", &self.model),
            ("elapsed", &self.elapsed),
            ("tokens", &self.tokens),
            ("cost", &self.cost),
            ("lane", &self.lane),
            ("transcript", &self.transcript),
            ("task", &self.task),
            ("summary", &self.summary),
            ("error", &self.error),
        ] {
            if let Some(text) = member {
                data.insert(name.to_owned(), Value::String(text.clone()));
            }
        }
        data
    }
}

/// The live child runs one session's table holds.
///
/// The table is the producer's whole state: a row per child in spawn order, the
/// sessions the row cap set aside, and a flag saying whether anything changed
/// since the last fact was taken. The delegate runtime is the only writer
/// ([`Self::spawn`], [`Self::transition`], [`Self::complete`], [`Self::remove`]);
/// the daemon is the only reader ([`Self::fact`]), and it publishes what it
/// takes.
#[derive(Debug, Default)]
pub struct SubagentTable {
    rows: Vec<(SessionId, Row)>,
    set_aside: BTreeSet<SessionId>,
    changed: bool,
}

impl SubagentTable {
    /// An empty table.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a child that just started.
    ///
    /// A session spawned twice replaces its row rather than adding a second: one
    /// child run is one row, which is what "one row per subagent" means. Past
    /// [`MAX_ROWS`] the row is counted in `hidden` and not stored, because the
    /// fact is bounded and the count is how it says so; the children the table
    /// does draw are the ones that started first, and a reader who needs the
    /// rest has the count rather than a shorter list that looks complete.
    pub fn spawn(&mut self, session: SessionId, row: Row) {
        if let Some(slot) = self.rows.iter_mut().find(|(key, _)| *key == session) {
            slot.1 = row;
        } else if self.rows.len() < MAX_ROWS {
            self.set_aside.remove(&session);
            self.rows.push((session, row));
        } else {
            self.set_aside.insert(session);
        }
        self.changed = true;
    }

    /// Move a row to `state`.
    ///
    /// A state a run is already in is not a change, so it publishes nothing: a
    /// child that reports `acting` twice is one transition, not two facts.
    /// Returns whether the row moved.
    pub fn transition(&mut self, session: SessionId, state: State) -> bool {
        let Some((_, row)) = self.rows.iter_mut().find(|(key, _)| *key == session) else {
            return false;
        };
        if row.state == state {
            return false;
        }
        row.state = state;
        self.changed = true;
        true
    }

    /// Say what the dispatch chose for a run that is already in the table.
    ///
    /// The model is the routing's answer and the runtime never knows it: the
    /// delegate starts a process, and the session that process runs in is
    /// billed to a model the dispatch picked. The door exists so the model
    /// arrives on the row the spawn created rather than in a second row.
    /// Returns whether anything changed.
    pub fn describe(&mut self, session: SessionId, model: &str) -> bool {
        let Some((_, row)) = self.rows.iter_mut().find(|(key, _)| *key == session) else {
            return false;
        };
        if row.model.as_deref() == Some(model) {
            return false;
        }
        row.model = Some(model.to_owned());
        self.changed = true;
        true
    }

    /// Update a live row's exact token count and cost without changing its
    /// state. The numbers are the child's own and are published as soon as the
    /// child reports a settled model call, so the rail shows live cost instead
    /// of waiting for the child to finish. Returns whether the row existed.
    pub fn progress(&mut self, session: SessionId, tokens: &str, cost: &str) -> bool {
        let Some((_, row)) = self.rows.iter_mut().find(|(key, _)| *key == session) else {
            return false;
        };
        let changed = row.tokens.as_deref() != Some(tokens) || row.cost.as_deref() != Some(cost);
        row.tokens = Some(tokens.to_owned());
        row.cost = Some(cost.to_owned());
        if changed {
            self.changed = true;
        }
        true
    }

    /// Complete a row: `done`, with the child's own token count and cost.
    ///
    /// Returns whether the row was there to complete, so a caller can tell a
    /// report for a run this table never held from one it settled.
    pub fn complete(&mut self, session: SessionId, tokens: &str, cost: &str) -> bool {
        let Some((_, row)) = self.rows.iter_mut().find(|(key, _)| *key == session) else {
            return false;
        };
        row.state = State::Done;
        row.tokens = Some(tokens.to_owned());
        row.cost = Some(cost.to_owned());
        self.changed = true;
        true
    }

    /// Remove a child that exited.
    ///
    /// Returns whether the row was there: the removal is the fact that the run
    /// is over, and the next fact the table states no longer lists it.
    pub fn remove(&mut self, session: SessionId) -> bool {
        let before = self.rows.len();
        self.rows.retain(|(key, _)| *key != session);
        let removed_row = self.rows.len() != before;
        let removed_set_aside = self.set_aside.remove(&session);
        if removed_row || removed_set_aside {
            self.changed = true;
        }
        removed_row || removed_set_aside
    }

    /// Record the task brief on a row that already exists.
    pub fn set_task(&mut self, session: SessionId, task: &str) -> bool {
        let Some((_, row)) = self.rows.iter_mut().find(|(key, _)| *key == session) else {
            return false;
        };
        if row.task.as_deref() == Some(task) {
            return false;
        }
        row.task = Some(task.to_owned());
        self.changed = true;
        true
    }

    /// Record a terminal summary or error on a row that already exists.
    pub fn settle(&mut self, session: SessionId, summary: &str, error: Option<&str>) -> bool {
        let Some((_, row)) = self.rows.iter_mut().find(|(key, _)| *key == session) else {
            return false;
        };
        row.summary = Some(summary.to_owned());
        row.error = error.map(str::to_owned);
        self.changed = true;
        true
    }

    /// Move a row to a terminal state when the child failed or was cancelled.
    pub fn conclude(&mut self, session: SessionId, state: State) -> bool {
        self.transition(session, state)
    }

    /// The rows, in spawn order.
    pub fn rows(&self) -> impl Iterator<Item = &Row> {
        self.rows.iter().map(|(_, row)| row)
    }

    /// How many rows the table holds.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.rows.len()
    }

    /// Whether the table holds no row.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// How many rows the bound left out.
    #[must_use]
    pub fn hidden(&self) -> u64 {
        u64::try_from(self.set_aside.len()).unwrap_or(u64::MAX)
    }

    /// The fact the table states, once, when something changed since the last
    /// one.
    ///
    /// `None` is "nothing to publish", not "no subagents": a table that has not
    /// changed publishes nothing, because the rail reads the newest fact in the
    /// log and a second copy of the same one is noise in it. An empty table that
    /// just lost its last row **does** state a fact - the empty one - so the
    /// rail stops drawing a child that exited.
    ///
    /// A fact past [`MAX_DISPLAY_CHARS`](crate::replen_kernel::protocol::MAX_DISPLAY_CHARS) is
    /// not clipped: the rows that do not fit are dropped from the end and
    /// counted in `hidden`, because a row cut in half would be a row about a run
    /// that is not the one it names.
    pub fn fact(&mut self) -> Option<DisplayFact> {
        if !self.changed {
            return None;
        }
        self.changed = false;
        for keep in (0..=self.rows.len()).rev() {
            let mut data = Map::new();
            data.insert(
                "agents".to_owned(),
                Value::Array(
                    self.rows
                        .iter()
                        .take(keep)
                        .map(|(session, row)| {
                            let mut data = row.data();
                            data.insert("id".to_owned(), Value::String(session.to_string()));
                            Value::Object(data)
                        })
                        .collect(),
                ),
            );
            let dropped = self
                .hidden()
                .saturating_add(u64::try_from(self.rows.len() - keep).unwrap_or(u64::MAX));
            if dropped > 0 {
                data.insert("hidden".to_owned(), Value::from(dropped));
            }
            if let Ok(fact) = DisplayFact::new(KIND, Value::Object(data)) {
                return Some(fact);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn session() -> SessionId {
        SessionId::generate()
    }

    #[test]
    fn every_state_has_one_word_and_the_machine_is_a_subset() {
        assert_eq!(State::ALL.len(), 8);
        let words: BTreeSet<&str> = State::ALL.iter().map(|state| state.as_str()).collect();
        assert_eq!(words.len(), State::ALL.len(), "two states share a word");
        for state in MACHINE {
            assert!(State::ALL.contains(&state), "{state:?} is not in ALL");
        }
        let not_live: Vec<&str> = State::ALL
            .iter()
            .filter(|state| !state.is_live())
            .map(|state| state.as_str())
            .collect();
        assert_eq!(
            not_live,
            vec!["done", "idle", "failed"],
            "a run past the path is not reported as live"
        );
    }

    #[test]
    fn two_children_in_two_states_carry_their_own_cost() -> Result<(), String> {
        let mut table = SubagentTable::new();
        let review = session();
        let implement = session();
        let mut reviewer = Row::new("reviewer");
        reviewer.lane = Some("lane-A6.27-review".to_owned());
        table.spawn(review, reviewer);
        table.spawn(implement, Row::new("implementer"));
        assert!(table.describe(review, "opus"));
        assert!(table.describe(implement, "deepseek-v4.1-flash"));
        assert!(table.transition(review, State::Acting));
        assert!(table.transition(implement, State::Reviewing));

        let fact = table.fact().ok_or("the first change states a fact")?;
        assert_eq!(fact.kind(), KIND);
        let agents = fact.data()["agents"].as_array().ok_or("agents")?;
        assert_eq!(agents.len(), 2, "one row per subagent");
        assert_eq!(agents[0]["role"], "reviewer");
        assert_eq!(agents[0]["state"], "acting");
        assert_eq!(agents[0]["model"], "opus");
        assert_eq!(agents[0]["lane"], "lane-A6.27-review");
        assert_eq!(agents[1]["role"], "implementer");
        assert_eq!(agents[1]["state"], "reviewing");
        assert_eq!(
            agents[1].get("tokens"),
            None,
            "a member the runtime has not spelled is absent, not `-`"
        );
        // The members are the documented ones and no others: a value, a repr or
        // a prompt would be a second thing the rail could draw.
        let members: Vec<&String> = agents[1].as_object().ok_or("row")?.keys().collect();
        for name in members {
            assert!(
                [
                    "role",
                    "state",
                    "model",
                    "elapsed",
                    "tokens",
                    "cost",
                    "lane",
                    "transcript",
                    "task",
                    "summary",
                    "error",
                    "id"
                ]
                .contains(&name.as_str()),
                "the row carries `{name}`, which is not a delegate member"
            );
        }
        assert!(fact.data().get("hidden").is_none(), "nothing was cut");

        // The reviewer finishes, with its own tokens and cost; the two rows no
        // longer share a state, which is the fact the item's proof asks for.
        assert!(table.complete(review, "12.3k", "unknown"));
        let settled = table.fact().ok_or("the completion states a fact")?;
        let agents = settled.data()["agents"].as_array().ok_or("agents")?;
        assert_eq!(agents[0]["state"], "done");
        assert_eq!(agents[0]["tokens"], "12.3k");
        assert_eq!(
            agents[0]["cost"], "unknown",
            "the cost is the child's own, and unknown is not zero"
        );
        assert_eq!(agents[1]["state"], "reviewing");
        Ok::<(), String>(())
    }

    #[test]
    fn a_state_a_row_is_already_in_publishes_nothing() {
        let mut table = SubagentTable::new();
        let child = session();
        table.spawn(child, Row::new("implementer"));
        assert!(table.fact().is_some(), "the spawn states a fact");
        assert!(table.fact().is_none(), "and only once");
        assert!(
            !table.transition(child, State::Queued),
            "reporting the state a row is already in moves nothing"
        );
        assert!(table.fact().is_none(), "so nothing is published");
        assert!(table.transition(child, State::Acting));
        assert!(table.fact().is_some(), "a real transition is published");
    }

    #[test]
    fn progress_updates_live_tokens_and_cost_before_completion() -> Result<(), String> {
        let mut table = SubagentTable::new();
        let child = session();
        table.spawn(child, Row::new("implementer"));
        let _ = table.fact();
        assert!(table.progress(child, "120", "$0.0100"));
        let fact = table.fact().ok_or("progress states a fact")?;
        let agents = fact.data()["agents"].as_array().ok_or("agents")?;
        assert_eq!(agents[0]["tokens"], "120");
        assert_eq!(agents[0]["cost"], "$0.0100");
        Ok::<(), String>(())
    }

    #[test]
    fn an_exit_removes_the_row_and_states_the_smaller_table() -> Result<(), String> {
        let mut table = SubagentTable::new();
        let first = session();
        let second = session();
        table.spawn(first, Row::new("implementer"));
        table.spawn(second, Row::new("reviewer"));
        let _ = table.fact();
        assert!(table.remove(first));
        let fact = table.fact().ok_or("the exit states a fact")?;
        let agents = fact.data()["agents"].as_array().ok_or("agents")?;
        assert_eq!(agents.len(), 1);
        assert_eq!(agents[0]["role"], "reviewer");
        assert!(!table.remove(first), "a second exit is not a second fact");
        assert!(table.remove(second));
        let empty = table.fact().ok_or("the last exit states a fact")?;
        assert_eq!(
            empty.data()["agents"],
            json!([]),
            "an empty table is stated, so the rail stops drawing the child"
        );
        Ok::<(), String>(())
    }

    #[test]
    fn the_bound_sets_rows_aside_and_counts_them() -> Result<(), String> {
        let mut table = SubagentTable::new();
        for _ in 0..=MAX_ROWS {
            table.spawn(session(), Row::new("implementer"));
        }
        assert_eq!(table.len(), MAX_ROWS);
        assert_eq!(table.hidden(), 1);
        let fact = table.fact().ok_or("the spawns state a fact")?;
        assert_eq!(fact.data()["hidden"], 1);
        assert_eq!(
            fact.data()["agents"].as_array().map(Vec::len),
            Some(MAX_ROWS)
        );
        Ok::<(), String>(())
    }

    #[test]
    fn a_fact_too_large_for_one_frame_drops_rows_rather_than_cutting_one() -> Result<(), String> {
        let mut table = SubagentTable::new();
        let mut oversized = Row::new("implementer");
        oversized.transcript = Some("x".repeat(crate::replen_kernel::protocol::MAX_DISPLAY_CHARS));
        table.spawn(session(), oversized);
        table.spawn(session(), Row::new("reviewer"));
        let fact = table.fact().ok_or("the fact is bounded, not refused")?;
        assert_eq!(
            fact.data()["agents"].as_array().map(Vec::len),
            Some(0),
            "the row that cannot travel is cut whole, and so is everything after it"
        );
        assert!(fact.data()["hidden"].as_u64().unwrap_or(0) >= 2);
        Ok::<(), String>(())
    }
}
