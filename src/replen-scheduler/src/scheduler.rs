//! The scheduler: ready jobs in, dispatches with reservations out.
//!
//! # The decision, in order
//!
//! 1. **Order the queue.** Dependency order is already a precondition: a
//!    [`Job`] exists only for an item `Plan::readiness` called ready. Within
//!    the queue the key is priority, then age (oldest submission first), then
//!    effort class, then size (shortest first), then item identity. Every
//!    component is total, so two runs over the same queue agree.
//! 2. **Starvation.** A job that has waited [`Limits::starvation_after`] ticks
//!    competes one class higher. The promotion changes the key and the
//!    dispatch reason, not the item.
//! 3. **Slots.** `min(max_subagents, cores)` lanes, minus the running jobs.
//!    A job that cannot get a lane stays queued with [`DeferralReason::NoLane`].
//! 4. **Deadline.** After [`Limits::deadline`] nothing new starts.
//! 5. **Conflicts.** The job is compared with every running job and every job
//!    already selected this tick. A conflict keeps it queued, naming the item
//!    and the rule.
//! 6. **Budget.** The plan ceiling and the global pool are both checked. A
//!    reservation is taken **before** the dispatch is reported; a dispatch
//!    with no reservation cannot exist. A shortage is a deferral, not an error.
//! 7. **Rate limit.** The model's bucket is charged one request. An empty
//!    bucket releases the reservation it just took and defers with the exact
//!    retry tick.
//!
//! # Completing a run
//!
//! [`Scheduler::finish`] settles the reservation with the measured usage and
//! returns the remainder. [`Scheduler::abandon`] releases it in full for a run
//! that never happened. Both remove the item from the running set; the one
//! thing there is no method for is spending without a reservation.
//!
//! # The state a scheduler does not own
//!
//! It does not own the board: the plan is read when a job is built, and a
//! transition that changes an item is the plan store's. It does not own the
//! graph: a job carries the impact set computed from one bounded subgraph. It
//! does not own the clock: `now` is an argument. It does not own a process:
//! spawning is `replen-delegates`'s, and a worktree is `replen-git`'s.
//!
//! Dropping a scheduler with running jobs leaves their reservations live in
//! the shared ledger. That is deliberate: the spend is real, and a scheduler
//! cannot decide on its way out whether the run it lost succeeded.

use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::sync::Arc;

use crate::replen_budget::{BudgetError, Ledger, Refund, Reservation, Settlement, Snapshot, Usage};
use crate::replen_core::{ItemId, PlanId};
use crate::replen_plan::Effort;

use crate::replen_scheduler::conflict::Conflict;
use crate::replen_scheduler::error::{Refusal, SchedulerError};
use crate::replen_scheduler::job::{Job, Priority};
use crate::replen_scheduler::limits::Limits;
use crate::replen_scheduler::plan::{
    Deferral, DeferralReason, Dispatch, DispatchReason, Schedule, Submission,
};
use crate::replen_scheduler::rate::RateTable;

/// One job waiting for a lane.
#[derive(Clone, Debug)]
struct Entry {
    job: Job,
    submitted_at: u64,
    weighted: u64,
}

/// One job holding a reservation and a lane.
#[derive(Debug)]
struct Running {
    job: Job,
    reservation: Reservation,
}

/// What one plan has reserved and spent, in credits.
#[derive(Clone, Copy, Debug)]
struct PlanUsage {
    ceiling: u64,
    reserved_credits: u64,
    spent_credits: u64,
}

impl PlanUsage {
    const fn new(ceiling: u64) -> Self {
        Self {
            ceiling,
            reserved_credits: 0,
            spent_credits: 0,
        }
    }

    const fn committed(self) -> u64 {
        self.spent_credits.saturating_add(self.reserved_credits)
    }
}

/// The scheduler: a bounded queue, a set of running jobs, and one ledger.
#[derive(Debug)]
pub struct Scheduler {
    limits: Limits,
    ledger: Arc<Ledger>,
    queue: Vec<Entry>,
    running: BTreeMap<ItemId, Running>,
    rate: RateTable,
    plans: BTreeMap<PlanId, PlanUsage>,
    #[cfg(test)]
    fail_next: Option<Failure>,
}

/// A ledger error forced by a unit test.
///
/// The public ledger cannot fail a reservation for any reason but shortage,
/// and a shortage is a deferral, so the two error exits in [`Scheduler::schedule`]
/// are not reachable from a public fixture. The fault is compiled in only for
/// the unit tests that prove those exits restore the pending queue.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Failure {
    /// Fail the next reservation.
    Reserve,
    /// Fail the next release after a rate limit.
    Release,
}

impl Scheduler {
    /// A scheduler over a shared ledger.
    ///
    /// # Errors
    ///
    /// [`crate::replen_scheduler::error::SetupError`] when a lane, a core or the queue is zero.
    pub fn new(
        limits: Limits,
        ledger: impl Into<Arc<Ledger>>,
    ) -> Result<Self, crate::replen_scheduler::error::SetupError> {
        limits.validate()?;
        Ok(Self {
            limits,
            ledger: ledger.into(),
            queue: Vec::new(),
            running: BTreeMap::new(),
            rate: RateTable::new(),
            plans: BTreeMap::new(),
            #[cfg(test)]
            fail_next: None,
        })
    }

    /// A scheduler over the default budget pool.
    ///
    /// # Errors
    ///
    /// The same setup errors as [`Self::new`].
    pub fn with_default_budget(
        limits: Limits,
    ) -> Result<Self, crate::replen_scheduler::error::SetupError> {
        Self::new(limits, Ledger::with_defaults())
    }

    /// Arm the next ledger failure, for the unit tests of the error exits.
    #[cfg(test)]
    const fn fail_next(&mut self, failure: Failure) {
        self.fail_next = Some(failure);
    }

    /// The limits this scheduler enforces.
    #[must_use]
    pub const fn limits(&self) -> &Limits {
        &self.limits
    }

    /// The budget pool, shared with every other owner of the `Arc`.
    #[must_use]
    pub fn ledger(&self) -> &Ledger {
        &self.ledger
    }

    /// The rate table.
    #[must_use]
    pub const fn rate(&self) -> &RateTable {
        &self.rate
    }

    /// The rate table, for configuration before the first dispatch.
    pub const fn rate_mut(&mut self) -> &mut RateTable {
        &mut self.rate
    }

    /// The same scheduler with a prepared rate table.
    #[must_use]
    pub fn with_rate(mut self, rate: RateTable) -> Self {
        self.rate = rate;
        self
    }

    /// The queued jobs, in queue order: insertion order before the first
    /// schedule, and the last schedule's evaluation order afterwards.
    pub fn pending(&self) -> impl Iterator<Item = &Job> {
        self.queue.iter().map(|entry| &entry.job)
    }

    /// How many jobs are queued.
    #[must_use]
    pub const fn pending_len(&self) -> usize {
        self.queue.len()
    }

    /// The running jobs, in identifier order.
    pub fn running(&self) -> impl Iterator<Item = &Job> {
        self.running.values().map(|running| &running.job)
    }

    /// How many jobs are running.
    #[must_use]
    pub fn running_len(&self) -> usize {
        self.running.len()
    }

    /// The pool as it stands now.
    #[must_use]
    pub fn snapshot(&self) -> Snapshot {
        self.ledger.snapshot()
    }

    /// Queue one job.
    ///
    /// A job that does not fit the queue is returned with
    /// [`DeferralReason::QueueFull`]; it is never dropped. Everything that
    /// cannot be admitted at all - a duplicate, a depth past the ceiling, a
    /// zero or overflowing reserve - is a [`Refusal`].
    ///
    /// # Errors
    ///
    /// [`Refusal::TooDeep`], [`Refusal::ZeroReserve`],
    /// [`Refusal::ReserveOverflow`], [`Refusal::Duplicate`] and
    /// [`Refusal::PlanCeilingMismatch`].
    pub fn enqueue(&mut self, job: Job, now: u64) -> Result<Submission, Refusal> {
        if job.depth > self.limits.max_depth {
            return Err(Refusal::TooDeep {
                item: job.id,
                depth: job.depth,
                max: self.limits.max_depth,
            });
        }
        if job.reserve_credits == 0 {
            return Err(Refusal::ZeroReserve { item: job.id });
        }
        let tokens_per_credit = self.ledger.snapshot().tokens_per_credit;
        let weighted =
            job.reserve_credits
                .checked_mul(tokens_per_credit)
                .ok_or(Refusal::ReserveOverflow {
                    item: job.id,
                    credits: job.reserve_credits,
                    tokens_per_credit,
                })?;
        if self.running.contains_key(&job.id)
            || self.queue.iter().any(|entry| entry.job.id == job.id)
        {
            return Err(Refusal::Duplicate { item: job.id });
        }
        match self.plans.get(&job.plan) {
            Some(usage) if usage.ceiling != job.plan_ceiling => {
                return Err(Refusal::PlanCeilingMismatch {
                    plan: job.plan,
                    existing: usage.ceiling,
                    offered: job.plan_ceiling,
                });
            }
            Some(_) => {}
            None => {
                self.plans
                    .insert(job.plan, PlanUsage::new(job.plan_ceiling));
            }
        }
        if self.queue.len() >= self.limits.queue_capacity {
            return Ok(Submission::Deferred {
                job: Box::new(job),
                reason: DeferralReason::QueueFull,
            });
        }
        self.queue.push(Entry {
            job,
            submitted_at: now,
            weighted,
        });
        Ok(Submission::Queued)
    }

    /// Decide what may start at `now`.
    ///
    /// Every admitted item has a live reservation by the time it appears in
    /// [`Schedule::dispatched`]. Everything else stays in the queue.
    ///
    /// # Errors
    ///
    /// [`SchedulerError::Budget`] for a ledger operation that failed for a
    /// reason waiting cannot fix. A pool that cannot afford a reservation is a
    /// deferral, not this.
    ///
    /// An error does **not** undo the dispatches already made in the same call:
    /// they stay in [`Scheduler::running`] with their reservations live, and the
    /// caller must settle or abandon them. The pending queue is restored in
    /// full before the error is returned, but the partial schedule is not: the
    /// running set is the only record of what was admitted before the failure.
    /// Treating `Err` as "nothing was admitted" would leak every such dispatch.
    pub fn schedule(&mut self, now: u64) -> Result<Schedule, SchedulerError> {
        let mut entries = std::mem::take(&mut self.queue);
        entries.sort_by_key(|entry| self.order_key(entry, now));
        let mut entries = entries.into_iter();

        let mut schedule = Schedule::default();
        let mut kept = Vec::new();
        let mut selected: Vec<Job> = Vec::new();
        let mut slots = self.free_lanes();

        while let Some(entry) = entries.next() {
            if let Some(reason) = self.deferral_for(&entry, &selected, slots, now) {
                schedule.deferred.push(Deferral {
                    item: entry.job.id,
                    reason,
                });
                kept.push(entry);
                continue;
            }
            #[cfg(test)]
            if self.fail_next == Some(Failure::Reserve) {
                self.fail_next = None;
                return self.stop_with_error(
                    kept,
                    entry,
                    entries,
                    SchedulerError::Budget {
                        error: BudgetError::ZeroReservation,
                    },
                );
            }
            let reservation = match self
                .ledger
                .reserve(entry.job.attribution.clone(), entry.weighted)
            {
                Ok(reservation) => reservation,
                Err(BudgetError::Insufficient {
                    requested,
                    available,
                }) => {
                    schedule.deferred.push(Deferral {
                        item: entry.job.id,
                        reason: DeferralReason::Budget {
                            requested,
                            available,
                        },
                    });
                    kept.push(entry);
                    continue;
                }
                Err(error) => {
                    return self.stop_with_error(
                        kept,
                        entry,
                        entries,
                        SchedulerError::Budget { error },
                    );
                }
            };
            if let Some(Err(retry_after)) = self.rate.try_take(&entry.job.model, now, 1) {
                #[cfg(test)]
                if self.fail_next == Some(Failure::Release) {
                    self.fail_next = None;
                    let error = match self.ledger.release(reservation) {
                        Ok(_) => BudgetError::ZeroReservation,
                        Err(error) => error,
                    };
                    return self.stop_with_error(
                        kept,
                        entry,
                        entries,
                        SchedulerError::Budget { error },
                    );
                }
                if let Err(error) = self.ledger.release(reservation) {
                    return self.stop_with_error(
                        kept,
                        entry,
                        entries,
                        SchedulerError::Budget { error },
                    );
                }
                schedule.deferred.push(Deferral {
                    item: entry.job.id,
                    reason: DeferralReason::RateLimited { retry_after },
                });
                kept.push(entry);
                continue;
            }

            self.admit(entry, reservation, now, &mut schedule, &mut selected);
            slots -= 1;
        }

        self.queue = kept;
        Ok(schedule)
    }

    /// The reason `entry` may not start at `now`, if any.
    ///
    /// The order is the decision order in the module docs: slots, deadline,
    /// conflicts, plan ceiling, global budget. Every check is a read, so
    /// computing a deferral leaves the plans and the ledger untouched.
    fn deferral_for(
        &self,
        entry: &Entry,
        selected: &[Job],
        slots: usize,
        now: u64,
    ) -> Option<DeferralReason> {
        if slots == 0 {
            return Some(DeferralReason::NoLane);
        }
        if let Some(at) = self.limits.expired(now) {
            return Some(DeferralReason::Deadline { at });
        }
        if let Some((item, conflict)) = self.conflict_with(&entry.job, selected) {
            return Some(DeferralReason::Conflict { item, conflict });
        }
        let usage = self
            .plans
            .get(&entry.job.plan)
            .copied()
            .unwrap_or_else(|| PlanUsage::new(entry.job.plan_ceiling));
        let committed = usage.committed();
        if committed.saturating_add(entry.job.reserve_credits) > usage.ceiling {
            return Some(DeferralReason::PlanCeiling {
                requested: entry.job.reserve_credits,
                committed,
                ceiling: usage.ceiling,
            });
        }
        let available = self.ledger.snapshot().available;
        if entry.weighted > available {
            return Some(DeferralReason::Budget {
                requested: entry.weighted,
                available,
            });
        }
        None
    }

    /// Record `entry` as dispatched with a live reservation.
    ///
    /// The dispatch is reported only after the reservation exists, the plan's
    /// reserved credits are charged, and the item joins the running set; the
    /// lane is spent by the caller.
    fn admit(
        &mut self,
        entry: Entry,
        reservation: Reservation,
        now: u64,
        schedule: &mut Schedule,
        selected: &mut Vec<Job>,
    ) {
        let waited = now.saturating_sub(entry.submitted_at);
        let promoted = waited >= self.limits.starvation_after;
        let priority = if promoted {
            entry.job.priority.promote()
        } else {
            entry.job.priority
        };
        if let Some(usage) = self.plans.get_mut(&entry.job.plan) {
            usage.reserved_credits = usage
                .reserved_credits
                .saturating_add(entry.job.reserve_credits);
        }
        schedule.dispatched.push(Dispatch {
            item: entry.job.id,
            model: entry.job.model.clone(),
            worktree: entry.job.worktree.clone(),
            reservation: reservation.id(),
            reason: DispatchReason {
                priority,
                waited,
                promoted,
                reserved: entry.weighted,
            },
        });
        selected.push(entry.job.clone());
        self.running.insert(
            entry.job.id,
            Running {
                job: entry.job,
                reservation,
            },
        );
    }

    /// Settle a running item's reservation with its measured usage.
    ///
    /// The remainder returns to the pool. The plan's usage records the spent
    /// credits so a later dispatch cannot exceed the plan's ceiling.
    ///
    /// # Errors
    ///
    /// [`SchedulerError::NotRunning`] when the item holds no lane, and
    /// [`SchedulerError::Budget`] when the ledger refuses the settlement.
    pub fn finish(&mut self, item: ItemId, usage: Usage) -> Result<Settlement, SchedulerError> {
        let running = self
            .running
            .remove(&item)
            .ok_or(SchedulerError::NotRunning { item })?;
        let Running {
            job, reservation, ..
        } = running;
        let settlement = self
            .ledger
            .settle(reservation, usage)
            .map_err(|error| SchedulerError::Budget { error })?;
        let tokens_per_credit = self.ledger.snapshot().tokens_per_credit;
        let spent_credits = if tokens_per_credit == 0 {
            0
        } else {
            settlement.actual.div_ceil(tokens_per_credit)
        };
        if let Some(usage) = self.plans.get_mut(&job.plan) {
            usage.reserved_credits = usage.reserved_credits.saturating_sub(job.reserve_credits);
            usage.spent_credits = usage.spent_credits.saturating_add(spent_credits);
        }
        Ok(settlement)
    }

    /// Return a running item's whole reservation, for a run that never spent it.
    ///
    /// # Errors
    ///
    /// [`SchedulerError::NotRunning`] when the item holds no lane, and
    /// [`SchedulerError::Budget`] when the ledger refuses the release.
    pub fn abandon(&mut self, item: ItemId) -> Result<Refund, SchedulerError> {
        let running = self
            .running
            .remove(&item)
            .ok_or(SchedulerError::NotRunning { item })?;
        let Running {
            job, reservation, ..
        } = running;
        let refund = self
            .ledger
            .release(reservation)
            .map_err(|error| SchedulerError::Budget { error })?;
        if let Some(usage) = self.plans.get_mut(&job.plan) {
            usage.reserved_credits = usage.reserved_credits.saturating_sub(job.reserve_credits);
        }
        Ok(refund)
    }

    /// Put the evaluated and unvisited entries back before reporting a ledger
    /// error.
    ///
    /// `schedule` takes the queue out to sort it. An error that returned
    /// without this would leave every pending job gone, so both error exits
    /// route through here: the current entry and everything the iterator has
    /// not reached go back into the queue, in their evaluation order.
    fn stop_with_error(
        &mut self,
        mut kept: Vec<Entry>,
        entry: Entry,
        rest: std::vec::IntoIter<Entry>,
        error: SchedulerError,
    ) -> Result<Schedule, SchedulerError> {
        kept.push(entry);
        kept.extend(rest);
        self.queue = kept;
        Err(error)
    }

    fn free_lanes(&self) -> usize {
        usize::try_from(self.limits.lanes())
            .unwrap_or(usize::MAX)
            .saturating_sub(self.running.len())
    }

    const fn order_key(
        &self,
        entry: &Entry,
        now: u64,
    ) -> (Reverse<Priority>, u64, Effort, u8, ItemId) {
        let waited = now.saturating_sub(entry.submitted_at);
        let priority = if waited >= self.limits.starvation_after {
            entry.job.priority.promote()
        } else {
            entry.job.priority
        };
        (
            Reverse(priority),
            entry.submitted_at,
            entry.job.effort,
            entry.job.size.weight(),
            entry.job.id,
        )
    }

    fn conflict_with(&self, job: &Job, selected: &[Job]) -> Option<(ItemId, Conflict)> {
        if let Some((item, conflict)) = self.running.values().find_map(|running| {
            job.conflict(&running.job)
                .map(|conflict| (running.job.id, conflict))
        }) {
            return Some((item, conflict));
        }
        selected
            .iter()
            .find_map(|other| job.conflict(other).map(|conflict| (other.id, conflict)))
    }
}

#[cfg(test)]
mod tests {
    use std::error::Error;
    use std::fmt::Display;
    use std::str::FromStr;

    use crate::replen_budget::{Attribution, PoolConfig};
    use crate::replen_core::{SessionId, WORKSPACE_MARKER};
    use crate::replen_plan::{Size, WorktreePath};

    use super::*;
    use crate::replen_scheduler::impact::ImpactSet;
    use crate::replen_scheduler::job::ModelKey;
    use crate::replen_scheduler::rate::TokenBucket;

    type Fallible = Result<(), Box<dyn Error>>;

    #[test]
    fn a_failed_reservation_restores_every_pending_job() -> Fallible {
        let mut scheduler = Scheduler::with_default_budget(Limits::default())?;
        assert!(matches!(scheduler.enqueue(job(1)?, 0)?, Submission::Queued));
        assert!(matches!(scheduler.enqueue(job(2)?, 0)?, Submission::Queued));

        scheduler.fail_next(Failure::Reserve);
        assert!(matches!(
            scheduler.schedule(0),
            Err(SchedulerError::Budget { .. })
        ));
        assert_eq!(scheduler.pending_len(), 2);
        assert_eq!(scheduler.running_len(), 0);

        // The queue is not just present but usable: both jobs dispatch next.
        let schedule = scheduler.schedule(1)?;
        assert_eq!(schedule.dispatched.len(), 2);
        Ok(())
    }

    #[test]
    fn a_failed_release_restores_the_pending_job() -> Fallible {
        let limits = Limits {
            max_subagents: 2,
            cores: 2,
            ..Limits::default()
        };
        let mut scheduler = Scheduler::new(limits, Ledger::new(PoolConfig::new(100, 1_000)?))?;
        scheduler
            .rate_mut()
            .insert(model(), TokenBucket::new(1, 1, 10)?);
        assert!(matches!(scheduler.enqueue(job(1)?, 0)?, Submission::Queued));
        assert!(matches!(scheduler.enqueue(job(2)?, 0)?, Submission::Queued));

        scheduler.fail_next(Failure::Release);
        assert!(matches!(
            scheduler.schedule(0),
            Err(SchedulerError::Budget { .. })
        ));
        // The `# Errors` contract: the error leaves the dispatch already made
        // in `running`, with its reservation live. Only the pending queue is
        // restored; the partial schedule is not returned.
        assert_eq!(scheduler.pending_len(), 1);
        assert_eq!(
            scheduler.running().map(|job| job.id).collect::<Vec<_>>(),
            vec![item(1)]
        );
        assert_eq!(scheduler.snapshot().live, 1);
        assert_eq!(scheduler.snapshot().reserved, 1_000);

        scheduler.finish(item(1), Usage::default())?;
        let schedule = scheduler.schedule(10)?;
        assert_eq!(schedule.dispatched.len(), 1);
        assert_eq!(schedule.dispatched[0].item, item(2));
        Ok(())
    }

    fn job(n: u64) -> Result<Job, Box<dyn Error>> {
        let id = item(n);
        Ok(Job {
            id,
            plan: plan_id(),
            plan_ceiling: 1_000,
            attribution: Attribution::new(session(), "implementer")?
                .with_plan(plan_id())
                .with_item(id),
            model: model(),
            worktree: WorktreePath::parse(format!("{WORKSPACE_MARKER}/worktrees/A6.8-unit-{n}"))?,
            deps: Vec::new(),
            scope: Vec::new(),
            exclusive: Vec::new(),
            impact: ImpactSet::empty(),
            size: Size::M,
            effort: Effort::Medium,
            reserve_credits: 1,
            priority: Priority::NORMAL,
            depth: 1,
        })
    }

    fn item(n: u64) -> ItemId {
        parse(&format!("item_{n:026}"))
    }

    fn plan_id() -> PlanId {
        parse("plan_0000000000000000000000000a")
    }

    fn session() -> SessionId {
        parse("sess_0000000000000000000000000a")
    }

    fn model() -> ModelKey {
        match ModelKey::new("synthetic", "deepseek-v4.1-flash") {
            Ok(model) => model,
            Err(error) => panic!("the fixture model should parse: {error}"),
        }
    }

    fn parse<T>(text: &str) -> T
    where
        T: FromStr,
        T::Err: Display,
    {
        match T::from_str(text) {
            Ok(value) => value,
            Err(error) => panic!("the fixture `{text}` should parse: {error}"),
        }
    }
}
