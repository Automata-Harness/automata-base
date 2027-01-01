//! The queue: prepare a round, land one change, prove the integrated tree.
//!
//! # The sequence, exactly
//!
//! The item's Work gives the order, and [`Queue::drain`] is that order:
//!
//! 1. Read the ready set from the dependencies ([`crate::replen_merge::order`]).
//! 2. For every ready candidate: merge `replen/dev` into its lane under the
//!    policy's [`Bring`], rerun the item's focused gates there. A candidate
//!    that fails is handed back; it does not land.
//! 3. Land **one** candidate through [`Lander::land`], which in production is
//!    `replen-git`'s [`Coordinator::merge`](crate::replen_git::Coordinator::merge). There is
//!    no second landing path in this crate.
//! 4. Run the full shared gate on the integrated tree.
//!    If the landing itself conflicted, the lander aborts the coordinator
//!    merge and the queue stops with the reviewed commit and the paths; the
//!    board records the same attempt and hands it to a resolver. No index is
//!    left half-merged.
//! 5. On green: delete the worktree and branch through the coordinator, then
//!    record the completion with the reviewed and merge commits.
//! 6. On red: reopen the item, leave the worktree in place, and block the
//!    queue. Nothing is rewritten to undo the merge: history is append-only.
//! 7. Release the lanes prepared in step 2 and re-prepare them against the new
//!    `replen/dev`; their focused gates run again because their base moved.
//!
//! # Why one at a time
//!
//! Two merges interleaved make the second one's gate meaningless: the tree it
//! tested is not the tree that lands. [`Queue::drain`] is a single loop with a
//! single `land` call per round, and the event log is the witness: no `Landed`
//! event appears between another `Landed` and the `Shared`/`Retired`/
//! `Completed` that follow it.
//!
//! # What is not here
//!
//! The board. A [`Completion`] is the record a coordinator applies to close an
//! item `done` with its merge commit; a [`Reopened`] is the record for the
//! other direction. This crate does not write the board under the marker, does not mint an
//! item state and does not dispatch a resolver. `A6.14` owns the recorded
//! merge attempt and the resolving agent; `A6.9` owns the decision and the
//! hand-off that make one necessary.
//!
//! The lane adapter is [`crate::replen_merge::lander`], and it is the only part that spawns
//! git. A [`Lander`] is a port so the queue's order can be tested against a
//! fake without pretending a second merge exists: the production type calls
//! the coordinator's method and nothing else for the landing step.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::replen_git::LaneName;

use crate::replen_merge::candidate::Candidate;
use crate::replen_merge::conflict::{Bring, ConflictOperation, Escalation, Policy, escalate};
use crate::replen_merge::error::{MergeError, QueueError};
use crate::replen_merge::gate::{Gate, GateRecord, Runner};
use crate::replen_merge::order::{Held, Order, order};

/// A lane brought up to date, ready for its focused gates.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Prepared {
    head: String,
    path: PathBuf,
    regenerated: Vec<String>,
}

impl Prepared {
    /// A prepared lane at `head` in `path`.
    #[must_use]
    pub fn new(head: impl Into<String>, path: PathBuf, regenerated: Vec<String>) -> Self {
        Self {
            head: head.into(),
            path,
            regenerated,
        }
    }

    /// The lane's head after the sync.
    #[must_use]
    pub fn head(&self) -> &str {
        &self.head
    }

    /// The lane's worktree, where focused gates run.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The mechanical gates that ran, by label.
    #[must_use]
    pub fn regenerated(&self) -> &[String] {
        &self.regenerated
    }
}

/// A change that landed on the integration branch.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Landing {
    commit: String,
    tree: PathBuf,
}

impl Landing {
    /// A landing at `commit`, whose integrated tree is `tree`.
    #[must_use]
    pub fn new(commit: impl Into<String>, tree: PathBuf) -> Self {
        Self {
            commit: commit.into(),
            tree,
        }
    }

    /// The merge commit.
    #[must_use]
    pub fn commit(&self) -> &str {
        &self.commit
    }

    /// The coordinator worktree the merge commit is checked out in.
    #[must_use]
    pub fn tree(&self) -> &Path {
        &self.tree
    }
}

/// What a candidate's item is handed to when it cannot land.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Handoff {
    /// A semantic conflict, on the ladder from the implementer to a new item.
    Conflict(Escalation),
    /// A focused gate that was not green; the change goes back unlanded.
    FocusedGate {
        /// The item.
        item: LaneName,
        /// The gate and its exit code.
        record: GateRecord,
    },
    /// The candidate declared no acceptance command, so nothing proved it.
    NoFocusedGate {
        /// The item.
        item: LaneName,
    },
    /// The lane could not be landed as submitted: missing, dirty, or carrying
    /// work the reviewer never saw.
    Refused {
        /// The item.
        item: LaneName,
        /// What must change before the next attempt.
        detail: String,
    },
}

/// One thing the queue did, in order.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Event {
    /// The integration branch was merged into the lane.
    Synced {
        /// The item.
        item: LaneName,
        /// The lane's head after the sync.
        head: String,
        /// The mechanical gates that ran, by label.
        regenerated: Vec<String>,
    },
    /// One focused gate ran in the lane.
    Focused {
        /// The item.
        item: LaneName,
        /// The gate and its exit code.
        record: GateRecord,
    },
    /// The coordinator merged the lane into `replen/dev`.
    Landed {
        /// The item.
        item: LaneName,
        /// The merge commit.
        commit: String,
    },
    /// One shared gate ran on the integrated tree.
    Shared {
        /// The item whose merge is being proved.
        item: LaneName,
        /// The gate and its exit code.
        record: GateRecord,
    },
    /// The lane's worktree and branch were removed after a green merge.
    Retired {
        /// The item.
        item: LaneName,
    },
    /// The item was recorded `done` with its merge commit.
    Completed {
        /// The item.
        item: LaneName,
        /// The merge commit.
        commit: String,
    },
    /// The full gate was red after the merge; the item is open again.
    Reopened {
        /// The item.
        item: LaneName,
        /// The merge commit that is now suspect.
        commit: String,
    },
    /// The candidate left the queue for a person or another item.
    HandedOff {
        /// The item.
        item: LaneName,
        /// Where it went.
        handoff: Handoff,
    },
}

/// The record that closes an item `done`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Completion {
    /// The item.
    pub item: LaneName,
    /// The commit the reviewer passed.
    pub reviewed: String,
    /// The merge commit on `replen/dev`.
    pub merge: String,
    /// The shared gates and their exit codes.
    pub gates: Vec<GateRecord>,
}

/// The record that reopens an item after a red full gate.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Reopened {
    /// The item.
    pub item: LaneName,
    /// The merge commit that did not survive the gate.
    pub merge: String,
    /// Every shared gate record, including the failing one.
    pub gates: Vec<GateRecord>,
}

/// A cleanup that could not happen after a green merge.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct CleanupFailure {
    /// The item whose lane is still there.
    pub item: LaneName,
    /// Why retirement was refused.
    pub detail: String,
}

/// Why the queue stopped.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Blocked {
    /// The full gate was not green on the integrated tree.
    RedGate {
        /// The item that landed.
        item: LaneName,
        /// The merge commit now on `replen/dev`.
        merge: String,
        /// The failing gate.
        gate: GateRecord,
    },
    /// The landing merge conflicted; the lander aborted it, so the coordinator
    /// worktree is clean.
    ///
    /// The conflict is the board's to record: `A6.14` writes the same reviewed
    /// commit, paths and region count as `merge_attempt` and hands it to a
    /// resolver. No further candidate can land until that record exists and a
    /// resolution is reviewed, so the queue stops with the detection intact and
    /// no index left mid-merge.
    MergeConflict {
        /// The item whose landing conflicted.
        item: LaneName,
        /// The commit a reviewer passed, whose landing conflicted.
        commit: String,
        /// Every unmerged path, in git's order.
        paths: Vec<String>,
    },
    /// A host or git failure the queue cannot read past.
    Landing {
        /// The item being prepared or landed.
        item: LaneName,
        /// What failed.
        detail: String,
    },
    /// The request could not be ordered.
    Order(QueueError),
}

/// Everything a queue run produced.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Run {
    /// The ordered log, which is the witness for "one change at a time".
    pub events: Vec<Event>,
    /// Items recorded `done`, with the reviewed and merge commits.
    pub completions: Vec<Completion>,
    /// Items reopened by a red full gate.
    pub reopenings: Vec<Reopened>,
    /// Candidates that left the queue for a person or another item.
    pub handoffs: Vec<Handoff>,
    /// Lanes a green merge could not retire.
    pub cleanup: Vec<CleanupFailure>,
    /// Candidates still waiting when the run ended.
    pub held: Vec<Held>,
    /// Why no further candidate could land, when one could not.
    pub blocked: Option<Blocked>,
}

impl Run {
    /// Whether the run finished without a red integrated tree or a host failure.
    ///
    /// A hand-off is not a red gate: an item returned to its implementer is the
    /// queue working, not the queue failing. A reopened item is different - the
    /// change already landed and the tree is not green - so it is not green.
    #[must_use]
    pub const fn tree_is_green(&self) -> bool {
        self.blocked.is_none() && self.reopenings.is_empty()
    }
}

/// The effects the queue needs from a lane.
///
/// The production implementation is [`crate::replen_merge::lander::CoordinatorLander`]. The
/// trait is deliberately narrow: `sync`, one landing, and retirement. There is
/// no `push`, no `rebase`, no `reset` and no second merge method, so a policy
/// that rewrites history has no operation to call.
pub trait Lander {
    /// Merge the integration branch into the candidate's lane and return the
    /// lane's new head and worktree.
    ///
    /// # Errors
    ///
    /// [`MergeError::Conflict`] for a semantic conflict, and the lane and
    /// process errors that mean the sync could not be attempted.
    fn sync(&mut self, candidate: &Candidate, policy: &Policy) -> Result<Prepared, MergeError>;

    /// Land the candidate's reviewed commit on the integration branch.
    ///
    /// # Errors
    ///
    /// [`MergeError::Conflict`] for a conflicting landing, which the lander
    /// aborts before returning so the coordinator worktree is clean; and the
    /// coordinator refusals that mean the lane is not landable.
    fn land(&mut self, candidate: &Candidate, message: &str) -> Result<Landing, MergeError>;

    /// Remove the lane's worktree and branch after a green merge.
    ///
    /// # Errors
    ///
    /// [`MergeError::Lane`] when retirement is refused, which the queue records
    /// as [`CleanupFailure`] rather than treating as a red merge.
    fn retire(&mut self, candidate: &Candidate) -> Result<(), MergeError>;
}

/// One run of the queue.
///
/// Built by [`Queue::of`], seeded with what already landed and what already
/// conflicted, then drained once. The queue consumes itself: a run is one
/// decision, and a half-drained queue is a state nobody needs.
#[derive(Clone, Debug)]
pub struct Queue {
    candidates: BTreeMap<LaneName, Candidate>,
    shared: Vec<Gate>,
    policy: Policy,
    done: BTreeSet<LaneName>,
    attempts: BTreeMap<LaneName, u32>,
}

impl Queue {
    /// Build a queue.
    ///
    /// # Errors
    ///
    /// [`QueueError::RewritesHistory`] for a rebase policy,
    /// [`QueueError::NoSharedGate`] when no full gate was declared, and
    /// [`QueueError::Duplicate`] for two candidates with one item.
    pub fn of<I, J>(candidates: I, shared: J, policy: Policy) -> Result<Self, QueueError>
    where
        I: IntoIterator<Item = Candidate>,
        J: IntoIterator<Item = Gate>,
    {
        if policy.bring() == Bring::Rebase {
            return Err(QueueError::RewritesHistory);
        }
        let shared: Vec<Gate> = shared.into_iter().collect();
        if shared.is_empty() {
            return Err(QueueError::NoSharedGate);
        }
        let mut queued = BTreeMap::new();
        for candidate in candidates {
            let item = candidate.item().clone();
            if queued.insert(item.clone(), candidate).is_some() {
                return Err(QueueError::Duplicate { item });
            }
        }
        Ok(Self {
            candidates: queued,
            shared,
            policy,
            done: BTreeSet::new(),
            attempts: BTreeMap::new(),
        })
    }

    /// Seed the set of items already closed `done`.
    pub fn already_done(&mut self, item: LaneName) {
        self.done.insert(item);
    }

    /// Seed how many conflicts this item already recorded.
    ///
    /// The board's `merge_attempt` count is the caller's; this only carries it
    /// into the ladder so a second run of the queue does not restart at the
    /// implementer rung.
    pub fn prior_conflicts(&mut self, item: LaneName, count: u32) {
        self.attempts.insert(item, count);
    }

    /// The current round, computed from the dependencies.
    ///
    /// # Errors
    ///
    /// [`QueueError::Cycle`] when the queued candidates depend on each other in
    /// a cycle.
    pub fn order(&self) -> Result<Order, QueueError> {
        order(&self.candidates, &self.done)
    }

    /// The shared gates, in order.
    #[must_use]
    pub fn shared(&self) -> &[Gate] {
        &self.shared
    }

    /// The policy.
    #[must_use]
    pub const fn policy(&self) -> &Policy {
        &self.policy
    }

    /// Drain the queue once.
    ///
    /// The loop is the item's Work in order. It stops on a red full gate, on a
    /// landing conflict (the lander aborts the merge, and the board records the
    /// attempt), on an unreadable host state, and when no candidate is ready;
    /// it does not stop for a candidate returned to its implementer, because
    /// the remaining independent candidates can still land.
    pub fn drain<L: Lander, R: Runner>(mut self, lander: &mut L, runner: &mut R) -> Run {
        let mut run = Run::default();
        loop {
            let round = match self.order() {
                Ok(round) => round,
                Err(error) => {
                    run.blocked = Some(Blocked::Order(error));
                    break;
                }
            };
            if round.ready.is_empty() {
                run.held = round.held;
                break;
            }
            let mut prepared: Vec<(Candidate, Prepared)> = Vec::new();
            for item in round.ready {
                let Some(candidate) = self.candidates.get(&item).cloned() else {
                    continue;
                };
                match self.prepare(&candidate, lander, runner, &mut run) {
                    Preparation::Ready(lane) => prepared.push((candidate, lane)),
                    Preparation::Dropped => {
                        self.candidates.remove(&item);
                    }
                    Preparation::Blocked => return run,
                }
            }
            let Some((candidate, _prepared)) = prepared.into_iter().next() else {
                // Every ready candidate left for a person. The next round is
                // strictly smaller, and a round with no ready candidate breaks
                // above.
                continue;
            };
            let outcome = self.land(&candidate, lander, runner, &mut run);
            self.candidates.remove(candidate.item());
            match outcome {
                Landed::Green => {
                    self.done.insert(candidate.item().clone());
                }
                Landed::Dropped => {}
                Landed::Blocked => return run,
            }
            // The other prepared lanes are released here: their `Prepared`
            // value is dropped, and the next round syncs them again against the
            // integration branch that just moved.
        }
        run
    }

    /// Sync one lane and rerun its focused gates.
    fn prepare<L: Lander, R: Runner>(
        &mut self,
        candidate: &Candidate,
        lander: &mut L,
        runner: &mut R,
        run: &mut Run,
    ) -> Preparation {
        if candidate.focused().is_empty() {
            Self::hand_off(
                candidate,
                Handoff::NoFocusedGate {
                    item: candidate.item().clone(),
                },
                run,
            );
            return Preparation::Dropped;
        }
        let prepared = match lander.sync(candidate, &self.policy) {
            Ok(prepared) => prepared,
            Err(error) => return self.respond(candidate, error, run).into_preparation(),
        };
        run.events.push(Event::Synced {
            item: candidate.item().clone(),
            head: prepared.head().to_owned(),
            regenerated: prepared.regenerated().to_vec(),
        });
        for gate in candidate.focused() {
            let record = runner.run(prepared.path(), gate).map_or_else(
                |_| GateRecord::did_not_run(gate),
                |completed| GateRecord::of(gate, &completed),
            );
            run.events.push(Event::Focused {
                item: candidate.item().clone(),
                record: record.clone(),
            });
            if !record.result.is_green() {
                Self::hand_off(
                    candidate,
                    Handoff::FocusedGate {
                        item: candidate.item().clone(),
                        record,
                    },
                    run,
                );
                return Preparation::Dropped;
            }
        }
        Preparation::Ready(prepared)
    }

    /// Land one change and prove the integrated tree.
    fn land<L: Lander, R: Runner>(
        &mut self,
        candidate: &Candidate,
        lander: &mut L,
        runner: &mut R,
        run: &mut Run,
    ) -> Landed {
        let message = candidate.merge_message();
        let landing = match lander.land(candidate, &message) {
            Ok(landing) => landing,
            Err(error) => return self.respond(candidate, error, run).into_landed(),
        };
        run.events.push(Event::Landed {
            item: candidate.item().clone(),
            commit: landing.commit().to_owned(),
        });
        let mut gates = Vec::new();
        for gate in &self.shared {
            let record = runner.run(landing.tree(), gate).map_or_else(
                |_| GateRecord::did_not_run(gate),
                |completed| GateRecord::of(gate, &completed),
            );
            run.events.push(Event::Shared {
                item: candidate.item().clone(),
                record: record.clone(),
            });
            let green = record.result.is_green();
            gates.push(record.clone());
            if !green {
                return Self::reopen(candidate, &landing, gates, record, run);
            }
        }
        match lander.retire(candidate) {
            Ok(()) => run.events.push(Event::Retired {
                item: candidate.item().clone(),
            }),
            Err(error) => run.cleanup.push(CleanupFailure {
                item: candidate.item().clone(),
                detail: error.to_string(),
            }),
        }
        run.events.push(Event::Completed {
            item: candidate.item().clone(),
            commit: landing.commit().to_owned(),
        });
        run.completions.push(Completion {
            item: candidate.item().clone(),
            reviewed: candidate.reviewed().to_owned(),
            merge: landing.commit().to_owned(),
            gates,
        });
        Landed::Green
    }

    /// Reopen the item and block the queue after a red full gate.
    ///
    /// The merge is not undone: reverting or resetting would rewrite the
    /// integration branch, and the item's own Work forbids both. The worktree
    /// stays too, because cleanup is only for a green merge.
    fn reopen(
        candidate: &Candidate,
        landing: &Landing,
        gates: Vec<GateRecord>,
        gate: GateRecord,
        run: &mut Run,
    ) -> Landed {
        run.events.push(Event::Reopened {
            item: candidate.item().clone(),
            commit: landing.commit().to_owned(),
        });
        run.reopenings.push(Reopened {
            item: candidate.item().clone(),
            merge: landing.commit().to_owned(),
            gates,
        });
        run.blocked = Some(Blocked::RedGate {
            item: candidate.item().clone(),
            merge: landing.commit().to_owned(),
            gate,
        });
        Landed::Blocked
    }

    /// Turn an action error into a hand-off or a block.
    fn respond(&mut self, candidate: &Candidate, error: MergeError, run: &mut Run) -> Response {
        match error {
            MergeError::Conflict { operation, paths } => {
                if paths.is_empty() {
                    run.blocked = Some(Blocked::Landing {
                        item: candidate.item().clone(),
                        detail: MergeError::EmptyConflict { operation }.to_string(),
                    });
                    return Response::Blocked;
                }
                let escalation = self.escalate(candidate.item(), operation, paths.clone());
                Self::hand_off(candidate, Handoff::Conflict(escalation), run);
                if operation == ConflictOperation::Land {
                    // The lander aborted the coordinator merge before returning,
                    // so the worktree is clean. The board records the reviewed
                    // commit and the paths as `merge_attempt`; the queue stops
                    // because no other candidate can land until a resolution is
                    // reviewed and the record is cleared.
                    run.blocked = Some(Blocked::MergeConflict {
                        item: candidate.item().clone(),
                        commit: candidate.reviewed().to_owned(),
                        paths,
                    });
                    return Response::Blocked;
                }
                Response::Dropped
            }
            other => {
                if is_a_lane_refusal(&other) {
                    Self::hand_off(
                        candidate,
                        Handoff::Refused {
                            item: candidate.item().clone(),
                            detail: other.to_string(),
                        },
                        run,
                    );
                    Response::Dropped
                } else {
                    run.blocked = Some(Blocked::Landing {
                        item: candidate.item().clone(),
                        detail: other.to_string(),
                    });
                    Response::Blocked
                }
            }
        }
    }

    /// Record one hand-off.
    fn hand_off(candidate: &Candidate, handoff: Handoff, run: &mut Run) {
        run.events.push(Event::HandedOff {
            item: candidate.item().clone(),
            handoff: handoff.clone(),
        });
        run.handoffs.push(handoff);
    }

    /// Escalate a semantic conflict and remember that it happened.
    fn escalate(
        &mut self,
        item: &LaneName,
        operation: ConflictOperation,
        paths: Vec<String>,
    ) -> Escalation {
        let prior = self.attempts.get(item).copied().unwrap_or(0);
        let escalation = escalate(item, operation, paths, prior);
        self.attempts.insert(item.clone(), prior.saturating_add(1));
        escalation
    }
}

/// The result of preparing one candidate.
enum Preparation {
    /// The lane is synced and every focused gate is green.
    Ready(Prepared),
    /// The candidate left the queue.
    Dropped,
    /// The queue cannot continue.
    Blocked,
}

impl Response {
    /// The preparation answer for the same decision.
    const fn into_preparation(self) -> Preparation {
        match self {
            Self::Dropped => Preparation::Dropped,
            Self::Blocked => Preparation::Blocked,
        }
    }

    /// The landing answer for the same decision.
    const fn into_landed(self) -> Landed {
        match self {
            Self::Dropped => Landed::Dropped,
            Self::Blocked => Landed::Blocked,
        }
    }
}

/// What an error did to the queue.
enum Response {
    /// The candidate left; the queue may continue.
    Dropped,
    /// The queue cannot continue.
    Blocked,
}

/// The result of landing one candidate.
enum Landed {
    /// The full gate was green and the item was recorded.
    Green,
    /// The candidate left for a person; the queue may continue.
    Dropped,
    /// The queue cannot continue.
    Blocked,
}

/// Whether an error sends the candidate back rather than stopping the queue.
///
/// A lane that is missing, dirty or carrying unreviewed work is a defect in
/// that item, not in the host; returning it lets independent candidates land.
/// A process or git failure is the host's, and the queue stops because the next
/// tree it read would be a guess.
const fn is_a_lane_refusal(error: &MergeError) -> bool {
    matches!(
        error,
        MergeError::UnreviewedCommit { .. }
            | MergeError::WorkAfterReview { .. }
            | MergeError::DirtyLane { .. }
            | MergeError::MergeInProgress { .. }
            | MergeError::MissingLane { .. }
            | MergeError::WrongLane { .. }
    )
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::path::{Path, PathBuf};

    use crate::replen_git::LaneName;

    use super::{Blocked, Completion, Event, Handoff, Lander, Landing, Prepared, Queue, Run};
    use crate::replen_merge::candidate::Candidate;
    use crate::replen_merge::conflict::{ConflictOperation, Policy};
    use crate::replen_merge::error::{MergeError, QueueError};
    use crate::replen_merge::gate::{Completed, Gate, GateRecord, GateResult, Runner};

    fn lane(name: &str) -> LaneName {
        match LaneName::new(name) {
            Ok(lane) => lane,
            Err(error) => panic!("{name} must be a lane name: {error}"),
        }
    }

    fn reviewed() -> String {
        String::from("0123456789abcdef0123456789abcdef01234567")
    }

    fn candidate(name: &str) -> Candidate {
        match Candidate::new(lane(name), "a title", reviewed()) {
            Ok(candidate) => candidate.with_focused([Gate::new("true")]),
            Err(error) => panic!("the candidate must be valid: {error}"),
        }
    }

    fn failing_candidate(name: &str) -> Candidate {
        match Candidate::new(lane(name), "a title", reviewed()) {
            Ok(candidate) => candidate.with_focused([Gate::labelled("fail", "false")]),
            Err(error) => panic!("the candidate must be valid: {error}"),
        }
    }

    /// Check that no second landing starts before the previous completion.
    ///
    /// Phases: 0 expects a `Landed`, 1 its `Shared`, 2 its `Retired`, 3 its
    /// `Completed`. A `Landed` in any phase but 0 is the interleaving this
    /// witness exists to refuse; a log that ends between phases or lands more
    /// than it completes is refused too.
    fn one_at_a_time(events: &[Event]) -> Result<(), String> {
        let mut phase = 0u8;
        let mut landings = 0usize;
        let mut completions = 0usize;
        for event in events {
            match event {
                Event::Landed { .. } => {
                    if phase != 0 {
                        return Err(format!("a landing began in phase {phase}"));
                    }
                    phase = 1;
                    landings += 1;
                }
                Event::Shared { .. } => {
                    if phase != 1 {
                        return Err(format!("a shared gate ran in phase {phase}"));
                    }
                    phase = 2;
                }
                Event::Retired { .. } => {
                    if phase != 2 {
                        return Err(format!("a retirement ran in phase {phase}"));
                    }
                    phase = 3;
                }
                Event::Completed { .. } => {
                    if phase != 3 {
                        return Err(format!("a completion ran in phase {phase}"));
                    }
                    phase = 0;
                    completions += 1;
                }
                _ => {}
            }
        }
        if phase != 0 {
            return Err(format!("the last landing ended in phase {phase}"));
        }
        if landings != completions {
            return Err(format!(
                "{landings} landing(s) but {completions} completion(s)"
            ));
        }
        Ok(())
    }

    #[derive(Default)]
    struct FakeLander {
        syncs: BTreeMap<LaneName, usize>,
        lands: Vec<LaneName>,
        retires: Vec<LaneName>,
        conflicts: BTreeSet<LaneName>,
        unreviewed: BTreeSet<LaneName>,
        fail_sync: bool,
        fail_retire: bool,
        conflict_on_land: bool,
    }

    impl Lander for FakeLander {
        fn sync(
            &mut self,
            candidate: &Candidate,
            _policy: &Policy,
        ) -> Result<Prepared, MergeError> {
            let count = self.syncs.entry(candidate.item().clone()).or_insert(0);
            *count += 1;
            if self.fail_sync {
                return Err(MergeError::Command {
                    command: String::from("merge --no-ff"),
                    code: Some(128),
                    stderr: String::from("the host refused the merge"),
                });
            }
            if self.conflicts.contains(candidate.item()) {
                return Err(MergeError::Conflict {
                    operation: ConflictOperation::Sync,
                    paths: vec![String::from("src/main.rs")],
                });
            }
            Ok(Prepared::new(
                format!("head-{}-{count}", candidate.item()),
                PathBuf::from(format!("/lane/{}", candidate.item())),
                Vec::new(),
            ))
        }

        fn land(&mut self, candidate: &Candidate, _message: &str) -> Result<Landing, MergeError> {
            self.lands.push(candidate.item().clone());
            if self.conflict_on_land {
                return Err(MergeError::Conflict {
                    operation: ConflictOperation::Land,
                    paths: vec![String::from("shared.txt")],
                });
            }
            if self.unreviewed.contains(candidate.item()) {
                return Err(MergeError::WorkAfterReview {
                    branch: candidate.branch(),
                    reviewed: candidate.reviewed().to_owned(),
                    commits: vec![String::from("deadbeef")],
                });
            }
            Ok(Landing::new(
                format!("merge-{}", candidate.item()),
                PathBuf::from("/coord"),
            ))
        }

        fn retire(&mut self, candidate: &Candidate) -> Result<(), MergeError> {
            self.retires.push(candidate.item().clone());
            if self.fail_retire {
                return Err(MergeError::Lane(
                    crate::replen_git::LaneError::BranchNotDeleted {
                        branch: candidate.branch(),
                        detail: String::from("the fixture refused the delete"),
                    },
                ));
            }
            Ok(())
        }
    }

    #[derive(Default)]
    struct FakeRunner {
        calls: Vec<(String, PathBuf)>,
        fail_shared: bool,
    }

    impl Runner for FakeRunner {
        fn run(&mut self, at: &Path, gate: &Gate) -> Result<Completed, MergeError> {
            self.calls.push((gate.label().to_owned(), at.to_path_buf()));
            let failed = gate.label() == "fail" || (at == Path::new("/coord") && self.fail_shared);
            Ok(Completed::exit(i32::from(failed)))
        }
    }

    fn drain(queue: Queue) -> (Run, FakeLander, FakeRunner) {
        let mut lander = FakeLander::default();
        let mut runner = FakeRunner::default();
        let run = queue.drain(&mut lander, &mut runner);
        (run, lander, runner)
    }

    #[test]
    fn one_at_a_time_and_cleanup_follows_the_green_gate() {
        let queue = match Queue::of(
            [candidate("A"), candidate("B")],
            [Gate::labelled("offline", "true")],
            Policy::merge(),
        ) {
            Ok(queue) => queue,
            Err(error) => panic!("the queue must build: {error}"),
        };
        let (run, lander, _runner) = drain(queue);
        assert!(run.tree_is_green(), "the run was not green: {run:?}");
        assert_eq!(lander.lands, vec![lane("A"), lane("B")]);

        // For each landing: Landed, then its Shared gate, Retired and Completed.
        // `one_at_a_time` advances the phase on Landed, so a second Landed
        // before Completed is red rather than silently accepted.
        if let Err(problem) = one_at_a_time(&run.events) {
            panic!("the event log interleaved: {problem}");
        }
        assert_eq!(run.completions.len(), 2);
        assert_eq!(run.completions[0].merge, "merge-A");
        assert_eq!(run.completions[0].reviewed, reviewed());
    }

    #[test]
    fn one_at_a_time_rejects_the_full_interleaving() {
        // The whole interleaving, not a prefix: with the pre-fix contract (no
        // phase advance on Landed) this log is *accepted* by the final phase
        // check, so only a named refusal at the second Landed pins the fix.
        let record = GateRecord {
            gate: String::from("offline"),
            exit: Some(0),
            result: GateResult::Green,
        };
        let events = [
            Event::Landed {
                item: lane("A"),
                commit: String::from("a"),
            },
            Event::Landed {
                item: lane("B"),
                commit: String::from("b"),
            },
            Event::Shared {
                item: lane("A"),
                record: record.clone(),
            },
            Event::Retired { item: lane("A") },
            Event::Completed {
                item: lane("A"),
                commit: String::from("a"),
            },
            Event::Shared {
                item: lane("B"),
                record,
            },
            Event::Retired { item: lane("B") },
            Event::Completed {
                item: lane("B"),
                commit: String::from("b"),
            },
        ];
        // `unwrap_err` is refused by the workspace's `unwrap_used` lint, so
        // this is the exact value instead: the old contract returns `Ok`, and
        // the assertion reds on the value, not on a panic.
        assert_eq!(
            one_at_a_time(&events),
            Err(String::from("a landing began in phase 1")),
            "the full interleaving must be refused at the second Landed"
        );
    }

    #[test]
    fn one_at_a_time_rejects_an_uncompleted_landing() {
        let events = [Event::Landed {
            item: lane("A"),
            commit: String::from("a"),
        }];
        assert_eq!(
            one_at_a_time(&events),
            Err(String::from("the last landing ended in phase 1")),
            "an uncompleted landing must be refused at the end of the log"
        );
    }

    #[test]
    fn a_red_full_gate_reopens_the_item_and_blocks_the_queue() {
        let queue = match Queue::of(
            [candidate("A"), candidate("B")],
            [Gate::labelled("offline", "false")],
            Policy::merge(),
        ) {
            Ok(queue) => queue,
            Err(error) => panic!("the queue must build: {error}"),
        };
        let mut lander = FakeLander::default();
        let mut runner = FakeRunner {
            fail_shared: true,
            ..FakeRunner::default()
        };
        let run = queue.drain(&mut lander, &mut runner);
        assert!(!run.tree_is_green());
        assert_eq!(run.completions.len(), 0, "a red gate recorded a completion");
        assert_eq!(run.reopenings.len(), 1);
        assert_eq!(run.reopenings[0].item, lane("A"));
        assert_eq!(run.reopenings[0].merge, "merge-A");
        assert_eq!(
            run.reopenings[0].gates[0].result,
            GateResult::Red,
            "the exit code did not survive into the record"
        );
        assert!(matches!(
            run.blocked,
            Some(Blocked::RedGate { ref item, .. }) if *item == lane("A")
        ));
        assert_eq!(
            lander.retires.len(),
            0,
            "a red merge retired the lane, so the worktree is gone"
        );
        assert!(lander.lands.iter().all(|item| item != &lane("B")));
    }

    #[test]
    fn a_prepared_lane_is_released_and_rehashed_after_a_landing() {
        let queue = match Queue::of(
            [candidate("A"), candidate("B")],
            [Gate::labelled("offline", "true")],
            Policy::merge(),
        ) {
            Ok(queue) => queue,
            Err(error) => panic!("the queue must build: {error}"),
        };
        let (run, lander, runner) = drain(queue);
        assert!(run.tree_is_green());
        assert_eq!(
            lander.syncs.get(&lane("B")),
            Some(&2),
            "B was not re-synced after A moved replen/dev"
        );
        let focused_b = runner
            .calls
            .iter()
            .filter(|(label, at)| label == "true" && at.as_path() == Path::new("/lane/B"))
            .count();
        assert_eq!(focused_b, 2, "B's focused gate did not run again");
        // B landed after its second sync, not the stale one.
        let last_sync_b = run
            .events
            .iter()
            .rposition(|event| matches!(event, Event::Synced { item, .. } if *item == lane("B")));
        let land_b = run
            .events
            .iter()
            .position(|event| matches!(event, Event::Landed { item, .. } if *item == lane("B")));
        assert!(last_sync_b < land_b, "B landed before its fresh sync");
    }

    #[test]
    fn the_full_gate_runs_on_the_integrated_tree() {
        let queue = match Queue::of(
            [candidate("A")],
            [Gate::labelled("offline", "true")],
            Policy::merge(),
        ) {
            Ok(queue) => queue,
            Err(error) => panic!("the queue must build: {error}"),
        };
        let (run, _lander, runner) = drain(queue);
        assert!(run.tree_is_green());
        let shared: Vec<&(String, PathBuf)> = runner
            .calls
            .iter()
            .filter(|(label, _)| label == "offline")
            .collect();
        assert_eq!(shared.len(), 1);
        assert_eq!(
            shared[0].1,
            Path::new("/coord"),
            "the shared gate ran outside the coordinator worktree"
        );
    }

    #[test]
    fn a_focused_gate_failure_is_returned_and_the_next_candidate_lands() {
        let queue = match Queue::of(
            [failing_candidate("A"), candidate("B")],
            [Gate::labelled("offline", "true")],
            Policy::merge(),
        ) {
            Ok(queue) => queue,
            Err(error) => panic!("the queue must build: {error}"),
        };
        let (run, lander, _runner) = drain(queue);
        assert_eq!(lander.lands, vec![lane("B")]);
        assert!(matches!(run.handoffs[0], Handoff::FocusedGate { .. }));
        assert_eq!(run.completions.len(), 1);
        assert_eq!(run.completions[0].item, lane("B"));
    }

    #[test]
    fn a_candidate_without_a_focused_gate_is_not_a_pass() {
        let bare = match Candidate::new(lane("A"), "a title", reviewed()) {
            Ok(candidate) => candidate,
            Err(error) => panic!("the candidate must be valid: {error}"),
        };
        let queue = match Queue::of([bare], [Gate::labelled("offline", "true")], Policy::merge()) {
            Ok(queue) => queue,
            Err(error) => panic!("the queue must build: {error}"),
        };
        let (run, lander, _runner) = drain(queue);
        assert_eq!(lander.lands, Vec::<LaneName>::new());
        assert!(matches!(run.handoffs[0], Handoff::NoFocusedGate { .. }));
    }

    #[test]
    fn work_after_review_is_returned_not_landed() {
        let queue = match Queue::of(
            [candidate("A")],
            [Gate::labelled("offline", "true")],
            Policy::merge(),
        ) {
            Ok(queue) => queue,
            Err(error) => panic!("the queue must build: {error}"),
        };
        let mut lander = FakeLander::default();
        lander.unreviewed.insert(lane("A"));
        let mut runner = FakeRunner::default();
        let run = queue.drain(&mut lander, &mut runner);
        assert!(matches!(run.handoffs[0], Handoff::Refused { .. }));
        assert!(run.completions.is_empty(), "unreviewed work was completed");
    }

    #[test]
    fn a_semantic_conflict_goes_to_the_implementer_and_does_not_take_a_side() {
        let queue = match Queue::of(
            [candidate("A")],
            [Gate::labelled("offline", "true")],
            Policy::merge(),
        ) {
            Ok(queue) => queue,
            Err(error) => panic!("the queue must build: {error}"),
        };
        let mut lander = FakeLander::default();
        lander.conflicts.insert(lane("A"));
        let mut runner = FakeRunner::default();
        let run = queue.drain(&mut lander, &mut runner);
        assert!(lander.lands.is_empty(), "a conflicted lane landed");
        match &run.handoffs[0] {
            Handoff::Conflict(crate::replen_merge::conflict::Escalation::ToImplementer {
                item,
                paths,
                ..
            }) => {
                assert_eq!(*item, lane("A"));
                assert_eq!(paths, &[String::from("src/main.rs")]);
            }
            other => panic!("the conflict did not reach the implementer: {other:?}"),
        }
    }

    #[test]
    fn a_rebase_policy_is_refused_before_a_lane_runs() {
        let result = Queue::of(
            [candidate("A")],
            [Gate::labelled("offline", "true")],
            Policy::rebase(),
        );
        assert!(matches!(result, Err(QueueError::RewritesHistory)));
    }

    #[test]
    fn a_queue_without_a_shared_gate_is_refused() {
        let result = Queue::of([candidate("A")], [], Policy::merge());
        assert!(matches!(result, Err(QueueError::NoSharedGate)));
    }

    #[test]
    fn a_duplicate_item_is_refused() {
        let result = Queue::of(
            [candidate("A"), candidate("A")],
            [Gate::labelled("offline", "true")],
            Policy::merge(),
        );
        assert!(matches!(result, Err(QueueError::Duplicate { .. })));
    }

    #[test]
    fn a_cycle_blocks_before_a_lane_is_synced() {
        let a = match Candidate::new(lane("A"), "a title", reviewed()) {
            Ok(candidate) => candidate.with_focused([Gate::new("true")]),
            Err(error) => panic!("the candidate must be valid: {error}"),
        };
        let a = match a.with_deps([lane("B")]) {
            Ok(candidate) => candidate,
            Err(error) => panic!("the dependency must be valid: {error}"),
        };
        let b = match Candidate::new(lane("B"), "a title", reviewed()) {
            Ok(candidate) => candidate.with_focused([Gate::new("true")]),
            Err(error) => panic!("the candidate must be valid: {error}"),
        };
        let b = match b.with_deps([lane("A")]) {
            Ok(candidate) => candidate,
            Err(error) => panic!("the dependency must be valid: {error}"),
        };
        let queue = match Queue::of([a, b], [Gate::labelled("offline", "true")], Policy::merge()) {
            Ok(queue) => queue,
            Err(error) => panic!("the queue must build: {error}"),
        };
        let (run, lander, _runner) = drain(queue);
        assert!(matches!(
            run.blocked,
            Some(Blocked::Order(QueueError::Cycle { .. }))
        ));
        assert!(
            lander.syncs.is_empty(),
            "a cycle reached a lane before it was refused"
        );
    }

    #[test]
    fn a_host_failure_blocks_the_queue() {
        let queue = match Queue::of(
            [candidate("A"), candidate("B")],
            [Gate::labelled("offline", "true")],
            Policy::merge(),
        ) {
            Ok(queue) => queue,
            Err(error) => panic!("the queue must build: {error}"),
        };
        let mut lander = FakeLander {
            fail_sync: true,
            ..FakeLander::default()
        };
        let mut runner = FakeRunner::default();
        let run = queue.drain(&mut lander, &mut runner);
        assert!(matches!(run.blocked, Some(Blocked::Landing { .. })));
        assert_eq!(run.completions, Vec::<Completion>::new());
        assert_eq!(lander.lands, Vec::<LaneName>::new());
    }

    #[test]
    fn a_landing_conflict_blocks_and_hands_the_record_to_the_board() {
        let queue = match Queue::of(
            [candidate("A")],
            [Gate::labelled("offline", "true")],
            Policy::merge(),
        ) {
            Ok(queue) => queue,
            Err(error) => panic!("the queue must build: {error}"),
        };
        let mut lander = FakeLander {
            conflict_on_land: true,
            ..FakeLander::default()
        };
        let mut runner = FakeRunner::default();
        let run = queue.drain(&mut lander, &mut runner);
        match &run.blocked {
            Some(Blocked::MergeConflict {
                item,
                commit,
                paths,
            }) => {
                assert_eq!(*item, lane("A"));
                assert_eq!(*commit, reviewed(), "the blocked record lost the commit");
                assert_eq!(paths, &[String::from("shared.txt")]);
            }
            other => panic!("a landing conflict did not block: {other:?}"),
        }
        assert!(matches!(
            run.handoffs[0],
            Handoff::Conflict(crate::replen_merge::conflict::Escalation::ToImplementer {
                operation: ConflictOperation::Land,
                ..
            })
        ));
        assert_eq!(run.completions, Vec::<Completion>::new());
        assert!(
            lander.retires.is_empty(),
            "a conflicted landing retired the lane"
        );
    }

    #[test]
    fn a_green_merge_records_the_completion_even_when_cleanup_fails() {
        let queue = match Queue::of(
            [candidate("A")],
            [Gate::labelled("offline", "true")],
            Policy::merge(),
        ) {
            Ok(queue) => queue,
            Err(error) => panic!("the queue must build: {error}"),
        };
        let mut lander = FakeLander {
            fail_retire: true,
            ..FakeLander::default()
        };
        let mut runner = FakeRunner::default();
        let run = queue.drain(&mut lander, &mut runner);
        assert!(run.tree_is_green());
        assert_eq!(run.completions.len(), 1, "a cleanup failure lost the merge");
        assert_eq!(run.cleanup.len(), 1);
        assert_eq!(run.cleanup[0].item, lane("A"));
    }

    #[test]
    fn a_gate_that_cannot_start_is_not_green() {
        struct Broken;
        impl Runner for Broken {
            fn run(&mut self, _at: &Path, gate: &Gate) -> Result<Completed, MergeError> {
                if gate.label() != "offline" {
                    return Ok(Completed::exit(0));
                }
                Err(MergeError::Process {
                    program: String::from("the gate"),
                    source: std::io::Error::new(std::io::ErrorKind::NotFound, "not installed"),
                })
            }
        }

        let queue = match Queue::of(
            [candidate("A")],
            [Gate::labelled("offline", "true")],
            Policy::merge(),
        ) {
            Ok(queue) => queue,
            Err(error) => panic!("the queue must build: {error}"),
        };
        let mut lander = FakeLander::default();
        let mut runner = Broken;
        let run = queue.drain(&mut lander, &mut runner);
        assert!(!run.tree_is_green());
        assert_eq!(run.reopenings.len(), 1);
        assert_eq!(run.reopenings[0].gates[0].result, GateResult::CannotRun);
    }

    #[test]
    fn a_completion_records_the_reviewed_and_merge_commits() {
        let completion = Completion {
            item: lane("A"),
            reviewed: reviewed(),
            merge: String::from("merge-A"),
            gates: Vec::new(),
        };
        assert_ne!(completion.reviewed, completion.merge);
    }
}
