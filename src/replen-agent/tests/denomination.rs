//! The loop reserves exactly one credit per turn.
//!
//! `replen_base::replen_agent::ONE_TURN` must equal the default budget's denomination
//! (`replen_base::replen_budget::PoolConfig::default().tokens_per_credit()`): the loop
//! reserves one credit before each model call, so a drift between the
//! two would silently over- or under-reserve. The SPEC.md cross-check
//! that once pinned the number to section 6 was removed with the
//! document tree in the main cleanup.

#[test]
fn the_loop_reserves_exactly_one_credit() {
    let credit = replen_base::replen_budget::PoolConfig::default().tokens_per_credit();
    assert_eq!(
        replen_base::replen_agent::ONE_TURN,
        credit,
        "the loop reserves ONE_TURN={} per model call, but the default budget \
         denominates a credit at {credit} weighted tokens",
        replen_base::replen_agent::ONE_TURN
    );
}
