//! The questions only a person may answer, and the answer they gave.
//!
//! `SPEC.md` section 4 puts the human on rung five, and names the decisions
//! that live there: public publication, risk acceptance, budget increase, the
//! first activation of a learned skill. This crate adds the two the build
//! method needs - cancelling an item the owner created, and widening an item's
//! scope - and keeps the whole set in one closed enum, because a gate that is
//! described in prose is a gate somebody forgets to raise.
//!
//! # An approval is for one gate, not for the board
//!
//! [`Approval`] carries the gate it answers. `Approval::granted(ScopeExpansion
//! { .. })` does not satisfy [`HumanGate::AcceptRisk`], and that is the whole
//! point: an operator who approved widening one item's scope has not thereby
//! approved landing a red gate. The comparison is on the value, so an approval
//! for `item_a` does not cover `item_b` either.
//!
//! # What a gate is not
//!
//! It is not containment. Raising a gate stops the orchestrator from applying
//! the action on its own; it does not stop anything else in the process, and it
//! is not a permission system. The permission broker and landlock are the
//! boundary; this is a decision the harness refuses to make by itself.

use core::fmt;

use crate::replen_core::ItemId;

/// A question only the owner may answer.
///
/// Six of them, and the set is closed: the orchestrator raises a gate it can
/// name, and a gate it cannot name is not a gate.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum HumanGate {
    /// The orchestrator has run out: no function can decide and no model is
    /// available.
    Escalation {
        /// The item it could not decide.
        item: ItemId,
    },
    /// Land work whose gate is red, or whose review carried advisory findings.
    AcceptRisk {
        /// The item.
        item: ItemId,
    },
    /// Cancel an item the owner created.
    ///
    /// A plan-authored item may be cancelled by the orchestrator, because the
    /// plan wrote it and the plan may withdraw it. An item the owner typed into
    /// the board is the owner's, and cancelling it is the owner's act.
    CancelUserCreated {
        /// The item.
        item: ItemId,
    },
    /// Touch a path outside an item's declared scope.
    ScopeExpansion {
        /// The item.
        item: ItemId,
        /// The path it wants to touch, which is outside its `scope`.
        glob: String,
    },
    /// Publish something outside the workspace.
    PublicPromotion {
        /// What would become public.
        what: String,
    },
    /// Raise the plan's budget ceiling.
    BudgetIncrease {
        /// The ceiling in force.
        from: i64,
        /// The ceiling asked for.
        to: i64,
    },
}

impl HumanGate {
    /// The stable code a report, a log line and a test agree on.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Escalation { .. } => "escalation",
            Self::AcceptRisk { .. } => "accept-risk",
            Self::CancelUserCreated { .. } => "cancel-user-created",
            Self::ScopeExpansion { .. } => "scope-expansion",
            Self::PublicPromotion { .. } => "public-promotion",
            Self::BudgetIncrease { .. } => "budget-increase",
        }
    }

    /// The item the gate is about, when it is about one.
    #[must_use]
    pub const fn item(&self) -> Option<ItemId> {
        match self {
            Self::Escalation { item }
            | Self::AcceptRisk { item }
            | Self::CancelUserCreated { item }
            | Self::ScopeExpansion { item, .. } => Some(*item),
            Self::PublicPromotion { .. } | Self::BudgetIncrease { .. } => None,
        }
    }
}

impl fmt::Display for HumanGate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Escalation { item } => write!(
                f,
                "nobody but a person can decide {item}: no function answered and no model was \
                 available"
            ),
            Self::AcceptRisk { item } => write!(
                f,
                "merging {item} over a red gate is the owner's risk to accept"
            ),
            Self::CancelUserCreated { item } => {
                write!(
                    f,
                    "cancelling {item} is the owner's act: the owner created it"
                )
            }
            Self::ScopeExpansion { item, glob } => write!(
                f,
                "{item} wants to touch `{glob}`, which is outside the scope it declared"
            ),
            Self::PublicPromotion { what } => {
                write!(f, "making `{what}` public leaves the workspace")
            }
            Self::BudgetIncrease { from, to } => write!(
                f,
                "the plan's budget ceiling is {from} and {to} was asked for: only the owner may \
                 raise it"
            ),
        }
    }
}

/// Check that the owner answered `gate`, or raise it.
///
/// The one place the question is asked. [`crate::replen_orchestrator::transition`] and
/// [`crate::replen_orchestrator::decision`] both call it, so the two halves of the policy cannot
/// disagree about what an approval is worth.
///
/// # Errors
///
/// Returns [`Veto::NeedsHuman`](crate::replen_orchestrator::error::Veto::NeedsHuman) when the
/// approval does not cover `gate`, naming the question the owner must answer.
pub fn require(
    approval: &Approval,
    gate: HumanGate,
) -> Result<(), crate::replen_orchestrator::error::Veto> {
    if approval.covers(&gate) {
        Ok(())
    } else {
        Err(crate::replen_orchestrator::error::Veto::NeedsHuman { gate })
    }
}

/// Whether the owner has answered a gate.
///
/// Two states, not three: there is no "probably", and a gate that has not been
/// answered is [`Approval::Absent`] whether nobody was asked or nobody replied.
/// The distinction an operator might want between those two lives in the
/// question's own record, not here.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub enum Approval {
    /// Nobody has answered.
    #[default]
    Absent,
    /// The owner answered this gate, and this gate only.
    Granted {
        /// Which question was answered.
        gate: HumanGate,
    },
}

impl Approval {
    /// The owner answered `gate`.
    #[must_use]
    pub const fn granted(gate: HumanGate) -> Self {
        Self::Granted { gate }
    }

    /// Whether this approval answers `gate`.
    ///
    /// A value comparison, so an approval names one question about one item:
    /// `ScopeExpansion` on one item does not cover the same gate on another,
    /// and no gate covers a different gate.
    #[must_use]
    pub fn covers(&self, gate: &HumanGate) -> bool {
        match self {
            Self::Absent => false,
            Self::Granted { gate: answered } => answered == gate,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(n: u64) -> ItemId {
        let text = format!("item_{n:026}");
        match ItemId::parse(&text) {
            Ok(id) => id,
            Err(error) => panic!("the fixture `{text}` should parse: {error}"),
        }
    }

    /// One of each gate, so a new variant has to be added here.
    fn every_gate() -> Vec<HumanGate> {
        vec![
            HumanGate::Escalation { item: item(1) },
            HumanGate::AcceptRisk { item: item(1) },
            HumanGate::CancelUserCreated { item: item(1) },
            HumanGate::ScopeExpansion {
                item: item(1),
                glob: String::from("crates/replen-plan/**"),
            },
            HumanGate::PublicPromotion {
                what: String::from("the plan export"),
            },
            HumanGate::BudgetIncrease { from: 100, to: 200 },
        ]
    }

    #[test]
    fn the_gate_set_is_the_six_the_design_names() {
        let codes: Vec<&str> = every_gate().iter().map(HumanGate::code).collect();
        assert_eq!(
            codes,
            vec![
                "escalation",
                "accept-risk",
                "cancel-user-created",
                "scope-expansion",
                "public-promotion",
                "budget-increase",
            ]
        );
    }

    #[test]
    fn an_approval_covers_its_own_gate_and_no_other() {
        for gate in every_gate() {
            let approval = Approval::granted(gate.clone());
            assert!(approval.covers(&gate), "{} was not covered", gate.code());
            for other in every_gate() {
                if other == gate {
                    continue;
                }
                assert!(
                    !approval.covers(&other),
                    "an approval for {} covered {}",
                    gate.code(),
                    other.code()
                );
            }
        }
        assert!(!Approval::Absent.covers(&HumanGate::AcceptRisk { item: item(1) }));
    }

    #[test]
    fn an_approval_for_one_item_does_not_cover_another() {
        let approval = Approval::granted(HumanGate::CancelUserCreated { item: item(1) });
        assert!(!approval.covers(&HumanGate::CancelUserCreated { item: item(2) }));
    }

    #[test]
    fn a_gate_about_an_item_names_it() {
        assert_eq!(
            HumanGate::AcceptRisk { item: item(1) }.item(),
            Some(item(1))
        );
        assert_eq!(HumanGate::BudgetIncrease { from: 1, to: 2 }.item(), None);
    }
}
