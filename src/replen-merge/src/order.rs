//! Dependency order, not completion order.
//!
//! A queue that landed items in the order they were reported would land a
//! dependent before its premise whenever the dependent's reviewer was faster.
//! [`order`] computes readiness from the dependencies every time it is asked,
//! exactly as the board computes it: a candidate is ready only when every item
//! it depends on has already landed. Readiness is never stored, because a
//! stored `ready` is a cache that goes stale the moment a dependency changes.
//!
//! # Why a round, and not one global sort
//!
//! Landing one item changes the premise of every other candidate: a held item
//! becomes ready, and a lane that was prepared against yesterday's `replen/dev` is
//! stale. The queue therefore prepares a round of ready candidates, lands one,
//! and asks again. That is also what makes the order a *dependency* order
//! rather than a topological curiosity: a candidate with an unmet dependency is
//! not in the round at all, and no amount of completion order moves it forward.
//!
//! # Cycles and external dependencies
//!
//! A dependency that is not queued and not done is external: the item is held
//! with the dependency named, which is a state the board can explain (the
//! dependency is still open). A cycle *among the queued candidates* is a
//! request defect and is refused before the first gate runs, because no order
//! satisfies it and a queue that spun would burn every lane's gates first.

use std::collections::{BTreeMap, BTreeSet};

use crate::replen_git::LaneName;

use crate::replen_merge::candidate::Candidate;
use crate::replen_merge::error::QueueError;

/// The candidates that may land now, and the ones still waiting.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Order {
    /// Candidates whose dependencies have all landed, in name order.
    pub ready: Vec<LaneName>,
    /// Candidates still waiting, with the items they wait for.
    pub held: Vec<Held>,
}

/// One candidate that cannot join the round yet.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Held {
    /// The item.
    pub item: LaneName,
    /// The dependencies that have not landed, in the candidate's order.
    pub waiting_on: Vec<LaneName>,
}

/// Read the current round from the queue and the set of done items.
///
/// # Errors
///
/// [`QueueError::Cycle`] when the queued candidates depend on each other in a
/// cycle. External dependencies are not a cycle; they hold their candidate and
/// are reported in [`Order::held`].
pub fn order(
    candidates: &BTreeMap<LaneName, Candidate>,
    done: &BTreeSet<LaneName>,
) -> Result<Order, QueueError> {
    refuse_a_cycle(candidates, done)?;
    let mut ready = Vec::new();
    let mut held = Vec::new();
    for (item, candidate) in candidates {
        let waiting_on: Vec<LaneName> = candidate
            .deps()
            .iter()
            .filter(|dependency| !done.contains(*dependency))
            .cloned()
            .collect();
        if waiting_on.is_empty() {
            ready.push(item.clone());
        } else {
            held.push(Held {
                item: item.clone(),
                waiting_on,
            });
        }
    }
    Ok(Order { ready, held })
}

/// Refuse candidates that can never become ready because they depend on each
/// other.
///
/// Kahn's algorithm over the queued candidates only. A dependency that is not
/// queued cannot participate in a cycle inside the queue, so it is not an edge;
/// it holds its candidate through [`order`] instead. What remains after the
/// pass are the nodes on or downstream of a cycle, and the error names them.
fn refuse_a_cycle(
    candidates: &BTreeMap<LaneName, Candidate>,
    done: &BTreeSet<LaneName>,
) -> Result<(), QueueError> {
    let mut in_degree: BTreeMap<&LaneName, usize> =
        candidates.keys().map(|item| (item, 0usize)).collect();
    let mut dependents: BTreeMap<&LaneName, Vec<&LaneName>> = BTreeMap::new();
    for (item, candidate) in candidates {
        for dependency in candidate.deps() {
            if done.contains(dependency) || !candidates.contains_key(dependency) {
                continue;
            }
            if let Some(count) = in_degree.get_mut(item) {
                *count += 1;
            }
            dependents.entry(dependency).or_default().push(item);
        }
    }
    let mut ready: BTreeSet<&LaneName> = in_degree
        .iter()
        .filter_map(|(item, degree)| (*degree == 0).then_some(*item))
        .collect();
    let mut visited = 0usize;
    while let Some(item) = ready.pop_first() {
        visited += 1;
        if let Some(children) = dependents.get(item) {
            for child in children {
                let child = *child;
                if let Some(count) = in_degree.get_mut(child) {
                    *count = count.saturating_sub(1);
                    if *count == 0 {
                        ready.insert(child);
                    }
                }
            }
        }
    }
    if visited == candidates.len() {
        return Ok(());
    }
    let mut blocked: Vec<LaneName> = in_degree
        .into_iter()
        .filter(|(_, degree)| *degree > 0)
        .map(|(item, _)| (*item).clone())
        .collect();
    blocked.sort();
    Err(QueueError::Cycle { items: blocked })
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use crate::replen_git::LaneName;

    use super::order;
    use crate::replen_merge::candidate::Candidate;
    use crate::replen_merge::error::QueueError;

    fn lane(name: &str) -> LaneName {
        match LaneName::new(name) {
            Ok(lane) => lane,
            Err(error) => panic!("{name} must be a lane name: {error}"),
        }
    }

    fn candidate(name: &str, deps: &[&str]) -> Candidate {
        let reviewed = String::from("0123456789abcdef0123456789abcdef01234567");
        let candidate = match Candidate::new(lane(name), "a title", reviewed) {
            Ok(candidate) => candidate,
            Err(error) => panic!("the candidate must be valid: {error}"),
        };
        match candidate.with_deps(deps.iter().map(|name| lane(name))) {
            Ok(candidate) => candidate,
            Err(error) => panic!("the dependencies must be valid: {error}"),
        }
    }

    fn queued(candidates: &[Candidate]) -> BTreeMap<LaneName, Candidate> {
        candidates
            .iter()
            .map(|candidate| (candidate.item().clone(), candidate.clone()))
            .collect()
    }

    #[test]
    fn a_dependency_comes_before_its_dependent_whatever_the_report_order() {
        // B was reported first, but A is its premise.
        let queue = queued(&[candidate("B", &["A"]), candidate("A", &[])]);
        let order = match order(&queue, &BTreeSet::new()) {
            Ok(order) => order,
            Err(error) => panic!("the order must exist: {error}"),
        };
        assert_eq!(order.ready, vec![lane("A")]);
        assert_eq!(order.held.len(), 1);
        assert_eq!(order.held[0].item, lane("B"));
        assert_eq!(order.held[0].waiting_on, vec![lane("A")]);
    }

    #[test]
    fn a_landed_dependency_releases_its_dependent() {
        let queue = queued(&[candidate("B", &["A"]), candidate("A", &[])]);
        let done = BTreeSet::from([lane("A")]);
        let order = match order(&queue, &done) {
            Ok(order) => order,
            Err(error) => panic!("the order must exist: {error}"),
        };
        assert!(order.ready.contains(&lane("B")));
    }

    #[test]
    fn an_external_dependency_holds_a_candidate_without_a_cycle() {
        let queue = queued(&[candidate("A6.9", &["A6.1"])]);
        let order = match order(&queue, &BTreeSet::new()) {
            Ok(order) => order,
            Err(error) => panic!("an external dependency is not a cycle: {error}"),
        };
        assert_eq!(order.ready, Vec::<LaneName>::new());
        assert_eq!(order.held[0].waiting_on, vec![lane("A6.1")]);
    }

    #[test]
    fn independent_candidates_are_ordered_by_name() {
        let queue = queued(&[candidate("B", &[]), candidate("A", &[])]);
        let order = match order(&queue, &BTreeSet::new()) {
            Ok(order) => order,
            Err(error) => panic!("the order must exist: {error}"),
        };
        assert_eq!(order.ready, vec![lane("A"), lane("B")]);
    }

    #[test]
    fn a_cycle_is_refused_before_any_gate_runs() {
        let queue = queued(&[candidate("A", &["B"]), candidate("B", &["A"])]);
        match order(&queue, &BTreeSet::new()) {
            Err(QueueError::Cycle { items }) => assert_eq!(items, vec![lane("A"), lane("B")]),
            other => panic!("a cycle was not refused: {other:?}"),
        }
    }
}
