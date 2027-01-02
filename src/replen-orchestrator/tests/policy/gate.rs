//! The questions only a person may answer.
//!
//! The gates are a closed vocabulary and an approval answers one of them. The
//! property under test is the one that makes the set worth having: an approval
//! is for one gate about one item, and no approval covers a different gate or a
//! different item. An operator who approved widening one item's scope has not
//! thereby approved landing a red gate.

use replen_base::replen_orchestrator::{Approval, HumanGate, require};

use crate::support::{Fallible, item};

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
fn each_gate_needs_its_own_approval() -> Fallible {
    for gate in every_gate() {
        let refused = match require(&Approval::Absent, gate.clone()) {
            Ok(()) => panic!("{} was answered without the owner", gate.code()),
            Err(veto) => veto,
        };
        assert_eq!(refused.code(), "needs-human");
        assert_eq!(refused.to_string(), format!("a person must answer: {gate}"));

        // The owner's answer for this gate is what unblocks it.
        assert!(require(&Approval::granted(gate.clone()), gate.clone()).is_ok());

        // And no other gate's answer does.
        for other in every_gate() {
            if other == gate {
                continue;
            }
            assert!(
                require(&Approval::granted(other.clone()), gate.clone()).is_err(),
                "an approval for {} covered {}",
                other.code(),
                gate.code()
            );
        }
    }
    Ok(())
}

#[test]
fn an_approval_names_the_item_it_is_about() -> Fallible {
    let approval = Approval::granted(HumanGate::CancelUserCreated { item: item(1) });
    assert!(require(&approval, HumanGate::CancelUserCreated { item: item(1) }).is_ok());
    let refused = require(&approval, HumanGate::CancelUserCreated { item: item(2) });
    assert!(
        refused.is_err(),
        "an approval crossed from one item to another"
    );
    Ok(())
}

#[test]
fn a_gate_is_a_sentence_an_operator_can_act_on() -> Fallible {
    // A gate whose message did not say what was being asked would be a gate an
    // operator has to read the code to answer.
    for gate in every_gate() {
        let text = gate.to_string();
        assert_ne!(text, "");
        assert!(
            text.len() > 20,
            "the message for {} is not a sentence: {text}",
            gate.code()
        );
    }
    assert!(
        HumanGate::BudgetIncrease { from: 100, to: 200 }
            .to_string()
            .contains("200")
    );
    Ok(())
}
