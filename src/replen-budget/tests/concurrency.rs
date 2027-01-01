//! The property the scheduler depends on, tested with threads.
//!
//! The claim under test is not "the ledger is consistent when nothing happens at
//! the same time". It is "sixteen reservations racing for the same credits
//! cannot overspend", and a test that made that claim without threads would be a
//! claim about nothing. So every test here spawns sixteen real threads, releases
//! them together on a [`Barrier`], and joins them - no `sleep`, no polling, no
//! host state.
//!
//! Two checks are deliberate. The ledger's own `snapshot()` is read after each
//! operation, and the admitted amount is also counted independently in an
//! [`AtomicU64`], because a ledger that agreed with itself about a wrong number
//! would pass the first check and fail the second.

use std::sync::Barrier;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;

use replen_base::replen_budget::{Attribution, BudgetError, Ledger, Reservation, Usage};
use replen_base::replen_core::SessionId;

/// The number of threads every test in this file races.
const THREADS: usize = 16;

/// A usage whose weighted cost is exactly `weighted`, at the default weights.
///
/// The default fresh-input weight is 4, so a multiple of four in weighted tokens
/// is a whole number of input tokens. Every caller passes a multiple of four.
fn usage_costing(weighted: u64) -> Usage {
    Usage {
        input: weighted / 4,
        ..Usage::default()
    }
}

/// A distinct, deterministic attribution per worker.
///
/// A fixed identifier, parsed rather than generated: the ledger reads no clock
/// and neither does its test.
fn who(index: usize) -> Attribution {
    let session = ok(
        SessionId::parse("sess_0000000000000000000000000a"),
        "the fixed session identifier parses",
    );
    ok(
        Attribution::new(session, format!("worker-{index}")),
        "a non-blank agent name validates",
    )
}

/// Take a value out of a result, saying what should have been there.
///
/// `expect` and `unwrap` are refused by this workspace's lint configuration,
/// tests included, so a test that wants a value it cannot get says so here.
fn ok<T, E>(result: Result<T, E>, message: &str) -> T {
    result.unwrap_or_else(|_| panic!("{message}"))
}

/// Settle every held reservation concurrently and return what was spent.
fn settle_all(
    ledger: &Ledger,
    held: Vec<Reservation>,
    cost: u64,
) -> Result<u64, Box<dyn std::error::Error>> {
    let capacity = ledger.snapshot().capacity;
    let barrier = Barrier::new(held.len());
    let settlements = thread::scope(|scope| {
        let mut handles = Vec::with_capacity(held.len());
        for reservation in held {
            let ledger = &ledger;
            let barrier = &barrier;
            handles.push(scope.spawn(move || -> Result<u64, BudgetError> {
                barrier.wait();
                let settlement = ledger.settle(reservation, usage_costing(cost))?;
                let snapshot = ledger.snapshot();
                assert!(
                    snapshot.committed() <= capacity,
                    "committed {} exceeded the pool of {capacity} after settlement",
                    snapshot.committed()
                );
                Ok(settlement.actual)
            }));
        }
        let mut settlements = Vec::with_capacity(handles.len());
        for handle in handles {
            settlements.push(ok(handle.join(), "a worker panicked"));
        }
        settlements
    });

    let mut spent = 0_u64;
    for settlement in settlements {
        spent += settlement?;
    }
    Ok(spent)
}

#[test]
fn sixteen_concurrent_never_overspend() -> Result<(), Box<dyn std::error::Error>> {
    let ledger = Ledger::with_defaults();
    let capacity = ledger.snapshot().capacity;
    // A tenth of the pool, so the race is not decided by luck: ten fit and six
    // do not, whatever order the threads arrive in.
    let request = capacity / 10;
    let expected_admitted = usize::try_from(capacity / request)
        .map_err(|_| String::from("the expected admission count does not fit in usize"))?;
    assert_eq!(expected_admitted, 10);

    let barrier = Barrier::new(THREADS);
    let admitted = AtomicU64::new(0);
    let attributions: Vec<Attribution> = (0..THREADS).map(who).collect();

    let outcomes =
        thread::scope(|scope| {
            let mut handles = Vec::with_capacity(THREADS);
            for attribution in attributions {
                let ledger = &ledger;
                let barrier = &barrier;
                let admitted = &admitted;
                handles.push(scope.spawn(move || -> Result<Option<Reservation>, BudgetError> {
                barrier.wait();
                match ledger.reserve(attribution, request) {
                    Ok(reservation) => {
                        // The independent count: the sum of what was admitted,
                        // kept outside the ledger.
                        let total = admitted.fetch_add(request, Ordering::SeqCst) + request;
                        assert!(
                            total <= capacity,
                            "{total} weighted tokens were admitted from a pool of {capacity}"
                        );
                        let snapshot = ledger.snapshot();
                        assert!(
                            snapshot.committed() <= capacity,
                            "committed {} exceeded the pool of {capacity}",
                            snapshot.committed()
                        );
                        assert!(
                            snapshot.deficit == 0,
                            "a reservation put the pool in deficit: {}",
                            snapshot.deficit
                        );
                        Ok(Some(reservation))
                    }
                    Err(BudgetError::Insufficient { .. }) => Ok(None),
                    Err(other) => Err(other),
                }
            }));
            }
            let mut outcomes = Vec::with_capacity(THREADS);
            for handle in handles {
                outcomes.push(ok(handle.join(), "a worker panicked"));
            }
            outcomes
        });

    let mut held = Vec::new();
    let mut refused = 0_usize;
    for outcome in outcomes {
        match outcome? {
            Some(reservation) => held.push(reservation),
            None => refused += 1,
        }
    }

    assert_eq!(held.len(), expected_admitted, "admitted reservations");
    assert_eq!(refused, THREADS - expected_admitted, "refused reservations");
    assert_eq!(admitted.load(Ordering::SeqCst), capacity);

    let full = ledger.snapshot();
    assert_eq!(full.reserved, capacity);
    assert_eq!(full.spent, 0);
    assert_eq!(full.available, 0);
    assert_eq!(full.deficit, 0);
    assert_eq!(full.live, expected_admitted);
    assert_eq!(full.committed(), capacity);

    // The second half of the property: the settlements race too, and the pool
    // must end at exactly what was spent - not at "about" what was spent.
    let spent = settle_all(&ledger, held, request / 2)?;
    assert_eq!(spent, (request / 2) * expected_admitted as u64);

    let end = ledger.snapshot();
    assert_eq!(end.spent, spent);
    assert_eq!(end.reserved, 0);
    assert_eq!(end.live, 0);
    assert_eq!(end.available, capacity - spent);
    assert_eq!(end.deficit, 0);
    Ok(())
}

#[test]
fn sixteen_concurrent_refunds_restore_the_pool_exactly() -> Result<(), Box<dyn std::error::Error>> {
    let ledger = Ledger::with_defaults();
    let before = ledger.snapshot();
    let barrier = Barrier::new(THREADS);
    let attributions: Vec<Attribution> = (0..THREADS).map(who).collect();

    let refunds = thread::scope(|scope| {
        let mut handles = Vec::with_capacity(THREADS);
        for (index, attribution) in attributions.into_iter().enumerate() {
            let ledger = &ledger;
            let barrier = &barrier;
            // Distinct amounts, so a refund that returned the wrong
            // reservation's credits would show up in the total.
            let amount = 1_000 * (index as u64 + 1);
            handles.push(scope.spawn(move || -> Result<u64, BudgetError> {
                let reservation = ledger.reserve(attribution, amount)?;
                barrier.wait();
                let refund = ledger.release(reservation)?;
                Ok(refund.returned)
            }));
        }
        let mut refunds = Vec::with_capacity(handles.len());
        for handle in handles {
            refunds.push(ok(handle.join(), "a worker panicked"));
        }
        refunds
    });

    let mut returned = 0_u64;
    for refund in refunds {
        returned += refund?;
    }
    let expected: u64 = (1..=THREADS as u64).map(|index| 1_000 * index).sum();
    assert_eq!(returned, expected);

    let after = ledger.snapshot();
    assert_eq!(after.available, before.available);
    assert_eq!(after.reserved, 0);
    assert_eq!(after.spent, 0);
    assert_eq!(after.live, 0);
    assert_eq!(after.deficit, 0);
    Ok(())
}

#[test]
fn concurrent_spend_and_refund_keep_the_invariant() -> Result<(), Box<dyn std::error::Error>> {
    // A long, mixed race: sixteen threads reserving, settling and releasing at
    // once, with a check after every operation. Nothing here is timed and
    // nothing waits on anything but the join.
    const ROUNDS: usize = 64;

    let ledger = Ledger::with_defaults();
    let capacity = ledger.snapshot().capacity;
    let spent = AtomicU64::new(0);
    let attributions: Vec<Attribution> = (0..THREADS).map(who).collect();

    let outcomes = thread::scope(|scope| {
        let mut handles = Vec::with_capacity(THREADS);
        for (index, attribution) in attributions.into_iter().enumerate() {
            let ledger = &ledger;
            let spent = &spent;
            handles.push(scope.spawn(move || -> Result<u64, BudgetError> {
                let mut mine = 0_u64;
                for round in 0..ROUNDS {
                    // A multiple of eight, so half of it is a whole number of
                    // fresh input tokens at weight 4.
                    let amount = 1_000 + ((index * 37 + round * 11) % 90) as u64 * 8;
                    let reservation = match ledger.reserve(attribution.clone(), amount) {
                        Ok(reservation) => reservation,
                        // Not now is a normal answer under contention.
                        Err(BudgetError::Insufficient { .. }) => continue,
                        Err(other) => return Err(other),
                    };
                    let snapshot = ledger.snapshot();
                    assert!(
                        snapshot.committed() <= capacity,
                        "committed {} exceeded the pool of {capacity}",
                        snapshot.committed()
                    );

                    if round % 3 == 2 {
                        let refund = ledger.release(reservation)?;
                        assert_eq!(refund.returned, amount);
                    } else {
                        let settlement = ledger.settle(reservation, usage_costing(amount / 2))?;
                        assert_eq!(settlement.actual, amount / 2);
                        mine += settlement.actual;
                    }

                    let snapshot = ledger.snapshot();
                    assert_eq!(snapshot.deficit, 0, "no overrun happened here");
                    assert!(
                        snapshot.committed() <= capacity,
                        "committed {} exceeded the pool of {capacity}",
                        snapshot.committed()
                    );
                }
                spent.fetch_add(mine, Ordering::SeqCst);
                Ok(mine)
            }));
        }
        let mut outcomes = Vec::with_capacity(THREADS);
        for handle in handles {
            outcomes.push(ok(handle.join(), "a worker panicked"));
        }
        outcomes
    });

    let mut total = 0_u64;
    for outcome in outcomes {
        total += outcome?;
    }
    assert_eq!(total, spent.load(Ordering::SeqCst));

    let end = ledger.snapshot();
    assert_eq!(end.spent, total);
    assert_eq!(end.reserved, 0);
    assert_eq!(end.live, 0);
    assert_eq!(end.available, capacity - total);
    assert_eq!(end.committed(), total);
    Ok(())
}

#[test]
fn the_ledger_is_send_and_sync() {
    // The concurrency claim is a claim about the type, so it is checked on the
    // type: replacing the mutex with a `RefCell` would fail to compile here
    // rather than silently making the pool single-threaded.
    fn assert_send_sync<T: Send + Sync>() {}
    fn assert_send<T: Send>() {}
    assert_send_sync::<Ledger>();
    assert_send::<Reservation>();
}
