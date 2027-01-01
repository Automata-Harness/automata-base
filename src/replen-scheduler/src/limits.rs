//! How much the scheduler may run at once.
//!
//! These are configuration, not measurement. The scheduler never asks the
//! machine how many cores it has: a test that read `available_parallelism`
//! would say something different on every host, and a scheduler whose answer
//! depends on the host cannot be replayed. The caller supplies the number of
//! useful cores, and [`Limits::lanes`] is the intersection of that number with
//! the subagent ceiling.
//!
//! # The clock is a parameter, never a read
//!
//! [`Limits::deadline`] is an absolute tick and [`Limits::starvation_after`] is
//! a duration in the same unit. Both are `u64` values supplied by the caller;
//! the scheduler compares them with the `now` it is handed and never calls
//! `SystemTime`. Milliseconds are the natural unit because the item identifiers
//! in `replen-core` already carry one, but nothing here assumes it.

use crate::replen_scheduler::error::SetupError;

/// How many lanes, how deep, and how long.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Limits {
    /// The most child runs that may hold a lane at once.
    pub max_subagents: u32,
    /// The deepest delegation depth, where the coordinator is depth zero.
    pub max_depth: u32,
    /// The useful cores on this host, as configuration.
    pub cores: u32,
    /// The most jobs the pending queue may hold.
    pub queue_capacity: usize,
    /// How long an item may wait before its priority is raised.
    ///
    /// Zero promotes every waiting item, which is almost never wanted; it is
    /// allowed so a test can state the threshold without inventing a duration.
    pub starvation_after: u64,
    /// The absolute tick after which no new dispatch is admitted.
    pub deadline: Option<u64>,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_subagents: 4,
            max_depth: 2,
            cores: 4,
            queue_capacity: 64,
            starvation_after: 60_000,
            deadline: None,
        }
    }
}

impl Limits {
    /// How many lanes may hold a child run right now.
    ///
    /// The smaller of the subagent ceiling and the useful-core count. A lane
    /// wider than the cores it can use is a promise the machine cannot keep.
    #[must_use]
    pub const fn lanes(&self) -> u32 {
        if self.max_subagents < self.cores {
            self.max_subagents
        } else {
            self.cores
        }
    }

    /// Whether the deadline has passed at `now`, and the tick it named.
    #[must_use]
    pub fn expired(&self, now: u64) -> Option<u64> {
        self.deadline.filter(|at| now >= *at)
    }

    /// Check the dimensions a scheduler cannot run with.
    ///
    /// # Errors
    ///
    /// [`SetupError`] for a zero lane, a zero core count or a zero queue.
    pub const fn validate(&self) -> Result<(), SetupError> {
        if self.max_subagents == 0 {
            return Err(SetupError::NoSubagents);
        }
        if self.cores == 0 {
            return Err(SetupError::NoCores);
        }
        if self.queue_capacity == 0 {
            return Err(SetupError::EmptyQueue);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lanes_are_the_narrower_of_subagents_and_cores() {
        let mut limits = Limits::default();
        assert_eq!(limits.lanes(), 4);
        limits.max_subagents = 8;
        limits.cores = 2;
        assert_eq!(limits.lanes(), 2);
        limits.max_subagents = 1;
        limits.cores = 8;
        assert_eq!(limits.lanes(), 1);
    }

    #[test]
    fn a_zero_dimension_is_refused() {
        let no_subagents = Limits {
            max_subagents: 0,
            ..Limits::default()
        };
        assert_eq!(no_subagents.validate(), Err(SetupError::NoSubagents));
        let no_cores = Limits {
            max_subagents: 1,
            cores: 0,
            ..Limits::default()
        };
        assert_eq!(no_cores.validate(), Err(SetupError::NoCores));
        let no_queue = Limits {
            max_subagents: 1,
            cores: 1,
            queue_capacity: 0,
            ..Limits::default()
        };
        assert_eq!(no_queue.validate(), Err(SetupError::EmptyQueue));
    }

    #[test]
    fn the_deadline_is_inclusive_of_the_tick_it_names() {
        let limits = Limits {
            deadline: Some(10),
            ..Limits::default()
        };
        assert_eq!(limits.expired(9), None);
        assert_eq!(limits.expired(10), Some(10));
        assert_eq!(limits.expired(11), Some(10));
    }
}
