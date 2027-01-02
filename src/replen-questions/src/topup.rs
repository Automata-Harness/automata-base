//! The budget top-up: the one question whose answer may raise capacity.
//!
//! # Why this is a question and not a ledger operation
//!
//! `replen-budget` refuses every reservation once a pool is in deficit, and that is
//! correct: an overrun has happened and must stay visible rather than be
//! absorbed. The consequence is that a deficit is permanent unless somebody
//! raises the capacity, and raising it is `SPEC.md` section 4's rung 5 - a human
//! decision, recorded as an event. It belongs to this crate because it is a
//! question to a person, and this crate owns the question machinery.
//!
//! # One direction only
//!
//! [`TopUp::propose`] refuses a capacity that does not exceed the current one,
//! and refuses a pool that has no deficit. Both refusals are about what a
//! top-up *is*:
//!
//! - a top-up may only ever increase capacity, so lowering it is a different
//!   decision with a different question, and letting one question do both would
//!   put "raise" and "lower" behind the same answer;
//! - a pool with no deficit has nothing to top up, so a question about it would
//!   be a question whose only honest answer is "no".
//!
//! The amount is a difference, never a new total, so the recorded answer cannot
//! be replayed into a different capacity by a pool whose capacity moved in
//! between.
//!
//! # What the answer becomes
//!
//! The question's options are the amounts on offer - the deficit itself, and
//! twice it - and a decline. Choosing one records the increase; the caller
//! applies it as a `budget.capacity_raised` event in `replen-budget`'s vocabulary.
//! This crate does not write that event: it owns the question, and the ledger
//! owns its own arithmetic.

use crate::replen_questions::ask::{Choice, QuestionDraft, QuestionKind};

/// A pool's state, as the ledger reported it.
///
/// Two numbers, because those are the two the top-up decision needs: what the
/// capacity is, and how far past it the spend has gone. The deficit is not
/// derived from a total here - the ledger owns that arithmetic - so the two
/// cannot disagree about what the pool holds.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Pool {
    /// The capacity, in work credits.
    pub capacity: u64,
    /// How far the committed spend has passed the capacity. Zero when the pool
    /// is not in deficit.
    pub deficit: u64,
}

impl Pool {
    /// A pool at a capacity, in deficit by this much.
    #[must_use]
    pub const fn new(capacity: u64, deficit: u64) -> Self {
        Self { capacity, deficit }
    }

    /// Whether there is anything to top up.
    #[must_use]
    pub const fn is_in_deficit(&self) -> bool {
        self.deficit > 0
    }
}

/// A proposed increase in capacity.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TopUp {
    current: u64,
    deficit: u64,
    increase: u64,
}

impl TopUp {
    /// Propose raising a pool's capacity by `increase`.
    ///
    /// # Errors
    ///
    /// [`QuestionError::NotAnIncrease`](crate::replen_questions::QuestionError::NotAnIncrease)
    /// when `increase` is zero - a top-up that raises nothing is not a top-up -
    /// and [`QuestionError::NoDeficit`](crate::replen_questions::QuestionError::NoDeficit) when
    /// the pool is not in deficit.
    pub const fn propose(
        pool: Pool,
        increase: u64,
    ) -> Result<Self, crate::replen_questions::QuestionError> {
        if !pool.is_in_deficit() {
            return Err(crate::replen_questions::QuestionError::NoDeficit {
                capacity: pool.capacity,
            });
        }
        if increase == 0 {
            return Err(crate::replen_questions::QuestionError::NotAnIncrease {
                current: pool.capacity,
                proposed: pool.capacity,
            });
        }
        Ok(Self {
            current: pool.capacity,
            deficit: pool.deficit,
            increase,
        })
    }

    /// The capacity the pool has now.
    #[must_use]
    pub const fn current(&self) -> u64 {
        self.current
    }

    /// The deficit this top-up was proposed against.
    #[must_use]
    pub const fn deficit(&self) -> u64 {
        self.deficit
    }

    /// How much the capacity would rise.
    #[must_use]
    pub const fn increase(&self) -> u64 {
        self.increase
    }

    /// The capacity after the increase, saturating rather than wrapping.
    ///
    /// A capacity that would overflow `u64` is a capacity nobody will reach;
    /// saturating keeps the answer monotonic, which is the property the
    /// arithmetic has to have.
    #[must_use]
    pub const fn capacity_after(&self) -> u64 {
        self.current.saturating_add(self.increase)
    }

    /// The question this proposal becomes.
    ///
    /// Two amounts and a decline, and the deficit is the recommendation: it is
    /// the smallest increase that ends the block, and a recommendation is the
    /// asker's opinion rather than a decision.
    #[must_use]
    pub fn draft(&self) -> QuestionDraft {
        let minimum = self.deficit;
        let double = self.deficit.saturating_mul(2);
        QuestionDraft::blocking(
            QuestionKind::BudgetTopUp,
            format!(
                "the budget is in deficit by {minimum} credits at a capacity of {}; raise it?",
                self.current
            ),
        )
        .with_choice(
            format!("raise capacity by {minimum}"),
            format!(
                "capacity becomes {}, which clears the deficit and lends nothing further",
                self.current.saturating_add(minimum)
            ),
        )
        .with_choice(
            format!("raise capacity by {double}"),
            format!(
                "capacity becomes {}, which leaves headroom for the rest of the wave",
                self.current.saturating_add(double)
            ),
        )
        .with_choice(
            String::from("do not raise it"),
            String::from("the pool stays in deficit and lends nothing until capacity changes"),
        )
        .recommending(0)
        .with_evidence(String::from(
            "replen-budget refuses every reservation while a deficit exists, which is why \
                 this is a question rather than an absorbed overrun",
        ))
        .with_evidence(format!(
            "capacity {}, deficit {}, committed {}",
            self.current,
            self.deficit,
            self.current.saturating_add(self.deficit)
        ))
    }

    /// The increase an answer chooses, when it chooses one.
    ///
    /// The draft's options are the two amounts and a decline, in that order, so
    /// the mapping is by index and total: `None` for the decline, and `None` for
    /// an index the draft does not have.
    #[must_use]
    pub const fn increase_for(&self, choice: usize) -> Option<u64> {
        match choice {
            0 => Some(self.deficit),
            1 => Some(self.deficit.saturating_mul(2)),
            _ => None,
        }
    }

    /// The option labels the draft offers, in order.
    #[must_use]
    pub fn choices(&self) -> Vec<Choice> {
        self.draft().choices().to_vec()
    }
}

#[cfg(test)]
mod tests {
    use super::{Pool, TopUp};
    use crate::replen_questions::ask::QuestionKind;
    use crate::replen_questions::error::QuestionError;

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn a_top_up_may_only_ever_increase_capacity() -> Fallible {
        let pool = Pool::new(1_000, 40);
        let top_up = TopUp::propose(pool, 40)?;
        assert_eq!(top_up.current(), 1_000);
        assert_eq!(top_up.increase(), 40);
        assert_eq!(top_up.capacity_after(), 1_040);
        assert!(top_up.capacity_after() > top_up.current());

        // Zero is not an increase.
        assert_eq!(
            TopUp::propose(pool, 0),
            Err(QuestionError::NotAnIncrease {
                current: 1_000,
                proposed: 1_000
            })
        );
        // And a pool with nothing wrong has nothing to top up.
        assert_eq!(
            TopUp::propose(Pool::new(1_000, 0), 40),
            Err(QuestionError::NoDeficit { capacity: 1_000 })
        );
        // The arithmetic saturates rather than wrapping: a capacity nobody can
        // reach still sorts above the one it came from.
        let huge = TopUp::propose(Pool::new(u64::MAX - 1, 5), 10)?;
        assert_eq!(huge.capacity_after(), u64::MAX);
        Ok(())
    }

    #[test]
    fn the_question_offers_the_deficit_the_double_and_a_decline() -> Fallible {
        let pool = Pool::new(500, 30);
        let top_up = TopUp::propose(pool, 30)?;
        let draft = top_up.draft();
        assert_eq!(draft.kind(), QuestionKind::BudgetTopUp);
        assert!(draft.is_blocking(), "a deficit blocks the plan");
        assert_eq!(draft.choices().len(), 3);
        assert_eq!(draft.recommendation(), Some(0));
        assert_eq!(top_up.increase_for(0), Some(30));
        assert_eq!(top_up.increase_for(1), Some(60));
        assert_eq!(
            top_up.increase_for(2),
            None,
            "the third option is a decline"
        );
        assert_eq!(top_up.increase_for(9), None);
        // The evidence names the two numbers the human needs to decide.
        let evidence = draft.evidence().join(" ");
        assert!(evidence.contains("capacity 500"), "{evidence}");
        assert!(evidence.contains("deficit 30"), "{evidence}");
        assert!(draft.text().contains("deficit by 30"), "{}", draft.text());
        Ok(())
    }
}
