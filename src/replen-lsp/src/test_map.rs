//! The test map: which tests exercise a symbol, over the graph's own selection.
//!
//! The question after a change is "which tests can see this", and this tree
//! already answers it: `crate::replen_graph::tests::tests_of` walks the code graph from a
//! changed symbol to the tests that reach it, lists the tests it can attribute
//! to nothing, and names the blind spots no static graph closes. This module
//! walks nothing a second time. It takes that answer as its input and adds the
//! one thing a selection cannot say about itself - whether it is about the
//! caller's tree.
//!
//! # The selection is the graph's
//!
//! A second traversal here would be a second rule for "which tests", and two
//! rules disagree the moment one of them is edited. So the rows are the graph's,
//! carried as the graph publishes them: `direct`, `transitive`, `unattributed`,
//! `unknown`, `claim` and the freshness envelope all travel through this module
//! untouched, and [`TestMap::to_json`] adds exactly two members to them,
//! `symbol` and `state`.
//!
//! This crate has no dependency on `replen-graph` and this module adds none: the
//! answer is an argument, so the caller that owns both the graph and the tree
//! reads it and hands it over. A row type declared here would be a second
//! declaration of the graph's, and the two would drift.
//!
//! # The row carries its own anchor
//!
//! A test row's position belongs to the thing that wrote it: the graph's
//! `test.file` and `test.name` are that test's address, and this module adds no
//! line to them and computes no position of its own. A derived relation that
//! recomputed a line would be a second position for one test, and the two would
//! disagree as soon as the file moved. What this module writes is the
//! *section* - which symbol was asked about, and which state the answer is in.
//!
//! # Five states, and four of them are unknown
//!
//! | state | meaning |
//! |---|---|
//! | [`MAPPED`] | the graph answered about the caller's tree; the rows and the blind spots are the graph's |
//! | [`STALE`] | the index was built at another commit; the rows describe that tree, so none are claimed here |
//! | [`UNINDEXED`] | the workspace has no index, so nothing can be attributed |
//! | [`NO_TESTS`] | the index holds no tests, so nothing can be attributed to any symbol |
//! | [`REFUSED`] | the graph refused for a reason of its own; its code and its sentence are carried |
//!
//! A stale graph is `unknown`, not empty. An answer with no test rows and an
//! answer with no *answer* are different claims: the first says "these tests
//! reach the symbol and no others do", the second says "nothing is known about
//! this tree". So a state other than [`MAPPED`] carries no `direct`,
//! `transitive` or `unattributed` member at all - not even an empty list - and a
//! caller that reads a missing list as "run nothing" has been told the truth,
//! where an empty list would have been the lie that nothing runs.
//!
//! `no-tests` is the missing input the parent item asks every tool to refuse
//! cleanly: an index that holds no tests answers "no test reaches this symbol"
//! about every symbol, which is vacuous rather than useful, so it is named as
//! the hole it is.
//!
//! # `unattributed` always runs
//!
//! Every test the graph cannot attribute to a symbol runs on every change - an
//! integration test that spawns a binary, a fixture-driven suite, a test whose
//! only call is through a table - and the graph never caps that list. This map
//! does not cap it either: it is not a second budget. [`TestMap::always_runs`]
//! is the list to run beside the attributed rows, and it is empty only when the
//! graph says the suite has no such test.
//!
//! # A missing input refuses, it does not answer
//!
//! An answer that is not the shape `TestSelection` serialises is
//! [`LspError::TestMapInput`], naming the member that was missing or malformed.
//! Reading a half-shaped answer would report "no tests" about an answer nobody
//! could read, which is the one thing this module must never do.

use std::path::PathBuf;

use serde_json::{Map, Value};

use crate::replen_lsp::error::LspError;

/// The graph answered about the caller's tree.
pub const MAPPED: &str = "mapped";
/// The index was built at another commit, so the answer is about another tree.
pub const STALE: &str = "stale";
/// The workspace has no index, so nothing can be attributed.
pub const UNINDEXED: &str = "unindexed";
/// The index holds no tests, so nothing can be attributed to any symbol.
pub const NO_TESTS: &str = "no-tests";
/// The graph refused for a reason of its own.
pub const REFUSED: &str = "refused";

/// The members a graph answer must carry as lists before this map reads it.
const LISTS: [&str; 3] = ["direct", "transitive", "unattributed"];

/// The member that carries the graph's blind spots.
const BLIND_SPOTS: &str = "unknown";

/// The member that carries the sentence no surface built on the graph may drop.
const CLAIM: &str = "claim";

/// The member that says how many tests the graph holds.
const SUITE: &str = "suite";

/// Which of the five states a map is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TestMapState {
    /// The graph answered about the caller's tree.
    Mapped,
    /// The index was built at another commit.
    Stale,
    /// The workspace has no index.
    Unindexed,
    /// The index holds no tests.
    NoTests,
    /// The graph refused for a reason of its own.
    Refused,
}

impl TestMapState {
    /// The word a caller branches on.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Mapped => MAPPED,
            Self::Stale => STALE,
            Self::Unindexed => UNINDEXED,
            Self::NoTests => NO_TESTS,
            Self::Refused => REFUSED,
        }
    }

    /// Whether the answer is unknown rather than a test set.
    ///
    /// Four of the five states are unknown, and the difference between them is
    /// what the caller does next: rebuild the index, re-run it at the right
    /// commit, index the tests it does not hold, or ask about a symbol the
    /// graph does hold.
    #[must_use]
    pub const fn is_unknown(self) -> bool {
        !matches!(self, Self::Mapped)
    }
}

impl std::fmt::Display for TestMapState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What the caller's `tests_of` call produced.
///
/// The caller is the only place that knows which of these happened: it holds
/// the graph and the tree, so it reads one and compares the other. This module
/// reads no file and runs nothing, which is why two calls over one answer agree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GraphAnswer {
    /// The graph answered about the caller's own tree: `tests_of`'s JSON.
    ///
    /// The shape is `TestSelection`'s serialised form. Anything else is
    /// [`LspError::TestMapInput`], never an empty selection.
    Answered(Value),
    /// The index recorded a commit the caller's tree is not at.
    Stale {
        /// The commit the index was built from.
        indexed: String,
        /// The commit the caller's tree is at.
        head: String,
    },
    /// The workspace has no index at all.
    Unindexed {
        /// The index path that is not there, so the reason names it.
        index: PathBuf,
    },
    /// The graph refused for a reason of its own.
    Refused {
        /// The graph's own stable spelling, carried rather than translated.
        code: String,
        /// The graph's own sentence.
        reason: String,
    },
}

/// Which tests exercise one symbol, and whether the answer is about this tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TestMap {
    /// The symbol the question was about.
    pub symbol: String,
    /// Which of the five states the answer is in.
    pub state: TestMapState,
    /// The graph's answer, unchanged, when the state is [`TestMapState::Mapped`].
    pub selection: Option<Value>,
    /// The graph's own code, when it refused.
    pub code: Option<String>,
    /// The one sentence that says why there is no test set, when there is none.
    pub reason: Option<String>,
}

impl TestMap {
    /// Map one symbol's graph answer.
    ///
    /// # Errors
    ///
    /// [`LspError::TestMapInput`] when [`GraphAnswer::Answered`] is not the
    /// shape the graph publishes: not an object, or missing one of `direct`,
    /// `transitive`, `unattributed`, `unknown` as a list, `claim` as a
    /// non-empty string, or `suite` as a count. A caller that handed over a
    /// truncated or foreign answer gets a refusal naming the member, not a map
    /// that reports no tests.
    pub fn of(symbol: impl Into<String>, answer: GraphAnswer) -> Result<Self, LspError> {
        let symbol = symbol.into();
        match answer {
            GraphAnswer::Answered(value) => {
                let selection = selection(&value)?;
                if suite(&selection) == 0 {
                    return Ok(Self {
                        symbol,
                        state: TestMapState::NoTests,
                        selection: None,
                        code: None,
                        reason: Some(
                            "the index holds no tests, so it attributes nothing to any symbol; \
                             index the tests before reading this map"
                                .to_owned(),
                        ),
                    });
                }
                Ok(Self {
                    symbol,
                    state: TestMapState::Mapped,
                    selection: Some(selection),
                    code: None,
                    reason: None,
                })
            }
            GraphAnswer::Stale { indexed, head } => Ok(Self {
                symbol,
                state: TestMapState::Stale,
                selection: None,
                code: None,
                reason: Some(format!(
                    "the index was built at `{indexed}` and the tree is at `{head}`: the tests it \
                     names belong to another tree, so none are claimed for this one"
                )),
            }),
            GraphAnswer::Unindexed { index } => Ok(Self {
                symbol,
                state: TestMapState::Unindexed,
                selection: None,
                code: None,
                reason: Some(format!(
                    "{} does not exist, so nothing can be attributed; build the index and ask \
                     again",
                    index.display()
                )),
            }),
            GraphAnswer::Refused { code, reason } => Ok(Self {
                symbol,
                state: TestMapState::Refused,
                selection: None,
                code: Some(code),
                reason: Some(reason),
            }),
        }
    }

    /// Whether the answer is a test set for the caller's tree.
    #[must_use]
    pub const fn mapped(&self) -> bool {
        matches!(self.state, TestMapState::Mapped)
    }

    /// The attributed rows, direct first, in the graph's order.
    ///
    /// Empty for every state but [`TestMapState::Mapped`], where it is the
    /// graph's own list: this module neither sorts nor re-ranks it.
    #[must_use]
    pub fn attributed(&self) -> Vec<&Value> {
        let Some(selection) = self.object() else {
            return Vec::new();
        };
        ["direct", "transitive"]
            .iter()
            .filter_map(|member| selection.get(*member))
            .filter_map(Value::as_array)
            .flatten()
            .collect()
    }

    /// The tests the graph attributes to nothing. These always run.
    #[must_use]
    pub fn always_runs(&self) -> &[Value] {
        self.list("unattributed")
    }

    /// The blind spots the graph named, unchanged.
    #[must_use]
    pub fn blind_spots(&self) -> &[Value] {
        self.list(BLIND_SPOTS)
    }

    /// The sentence every answer built on the selection carries.
    #[must_use]
    pub fn claim(&self) -> Option<&str> {
        self.selection.as_ref()?.get(CLAIM)?.as_str()
    }

    /// The map as one JSON object: the graph's answer, with `symbol` and
    /// `state` added.
    ///
    /// A state other than [`MAPPED`] adds `reason` (and `code` when the graph
    /// refused) to an object that holds no test rows at all, which is the
    /// difference between "nothing is known" and "nothing runs".
    #[must_use]
    pub fn to_json(&self) -> Value {
        let mut object: Map<String, Value> = self.object().cloned().unwrap_or_default();
        object.insert("symbol".to_owned(), Value::String(self.symbol.clone()));
        object.insert(
            "state".to_owned(),
            Value::String(self.state.as_str().to_owned()),
        );
        if let Some(code) = &self.code {
            object.insert("code".to_owned(), Value::String(code.clone()));
        }
        if let Some(reason) = &self.reason {
            object.insert("reason".to_owned(), Value::String(reason.clone()));
        }
        Value::Object(object)
    }

    /// The graph's answer as an object, when the state is `mapped`.
    fn object(&self) -> Option<&Map<String, Value>> {
        self.selection.as_ref()?.as_object()
    }

    /// One of the graph's lists, empty when the answer carries none.
    fn list(&self, member: &str) -> &[Value] {
        self.object()
            .and_then(|selection| selection.get(member))
            .and_then(Value::as_array)
            .map_or(&[], Vec::as_slice)
    }
}

/// The graph's answer, checked for the shape this module reads.
///
/// The check is the point: a member this map cannot find would otherwise read
/// as an empty list, and an empty list is the claim that nothing runs.
fn selection(answer: &Value) -> Result<Value, LspError> {
    let Some(object) = answer.as_object() else {
        return Err(shape(
            "answer",
            "is not a JSON object; `tests_of` answers an object",
        ));
    };
    for member in LISTS.iter().copied().chain([BLIND_SPOTS]) {
        match object.get(member) {
            Some(Value::Array(_)) => {}
            Some(_) => return Err(shape(member, "is not a list")),
            None => return Err(shape(member, "is missing")),
        }
    }
    match object.get(CLAIM) {
        Some(Value::String(claim)) if !claim.is_empty() => {}
        Some(_) => return Err(shape(CLAIM, "is not a non-empty string")),
        None => return Err(shape(CLAIM, "is missing")),
    }
    match object.get(SUITE) {
        Some(Value::Number(suite)) if suite.as_u64().is_some() => {}
        Some(_) => return Err(shape(SUITE, "is not a count")),
        None => return Err(shape(SUITE, "is missing")),
    }
    Ok(answer.clone())
}

/// How many tests the graph holds, from a checked answer.
fn suite(selection: &Value) -> u64 {
    selection
        .get(SUITE)
        .and_then(Value::as_u64)
        .unwrap_or_default()
}

/// A refused answer, naming the member.
fn shape(member: &str, message: &str) -> LspError {
    LspError::TestMapInput {
        member: member.to_owned(),
        message: message.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// One answer in the shape `TestSelection` serialises, with one row of each
    /// class so every member is populated.
    fn answer() -> Value {
        json!({
            "direct": [{
                "test": {
                    "symbol": {"project": "replen", "key": "tests/binding.rs#a_bound_binding"},
                    "file": "tests/binding.rs",
                    "name": "a_bound_binding",
                    "runner": "cargo",
                },
                "via": "calls",
                "hops": 1,
                "confidence": "resolved",
            }],
            "transitive": [],
            "unattributed": [{
                "symbol": {"project": "replen", "key": "tests/cli.rs#a_spawned_binary"},
                "file": "tests/cli.rs",
                "name": "a_spawned_binary",
                "runner": "cargo",
            }],
            "unknown": [{
                "kind": "dispatch_table",
                "subject": null,
                "detail": "a dispatch table or a value passed at run time is a reference, not a call",
            }],
            "graph_commit": "9f2c1ab",
            "depth": 2,
            "suite": 412,
            "claim": "A subset for iteration; the merge gate runs the full suite.",
        })
    }

    #[test]
    fn test_map_states_have_one_spelling_each() {
        assert_eq!(TestMapState::Mapped.as_str(), MAPPED);
        assert_eq!(TestMapState::Stale.as_str(), STALE);
        assert_eq!(TestMapState::Unindexed.as_str(), UNINDEXED);
        assert_eq!(TestMapState::NoTests.as_str(), NO_TESTS);
        assert_eq!(TestMapState::Refused.as_str(), REFUSED);
        assert!(!TestMapState::Mapped.is_unknown());
        for state in [
            TestMapState::Stale,
            TestMapState::Unindexed,
            TestMapState::NoTests,
            TestMapState::Refused,
        ] {
            assert!(state.is_unknown(), "{state} is not a test set");
        }
    }

    #[test]
    fn test_map_refuses_an_answer_that_is_not_the_graphs_shape() -> TestResult {
        // A missing list is the case that matters: read as empty it would say
        // nothing runs about an answer nobody could read.
        for member in [
            "direct",
            "transitive",
            "unattributed",
            "unknown",
            "claim",
            "suite",
        ] {
            let mut broken = answer();
            let object = broken.as_object_mut().ok_or("the fixture is an object")?;
            object.remove(member);
            let refused = TestMap::of("Counter::increment", GraphAnswer::Answered(broken))
                .err()
                .ok_or_else(|| format!("a missing `{member}` must be refused"))?;
            assert_eq!(refused.code(), "lsp-test-map-input");
            assert_eq!(
                refused.details()["member"],
                json!(member),
                "the refusal names the member: {refused}"
            );
        }
        let not_an_object = TestMap::of("x", GraphAnswer::Answered(json!(["direct"])))
            .err()
            .ok_or("an array is not an answer")?;
        assert_eq!(not_an_object.details()["member"], json!("answer"));
        // A member of the wrong type is refused too, rather than coerced.
        let mut wrong = answer();
        if let Some(object) = wrong.as_object_mut() {
            object.insert("direct".to_owned(), json!({"hops": 1}));
        }
        let refused = TestMap::of("x", GraphAnswer::Answered(wrong))
            .err()
            .ok_or("a `direct` that is not a list is refused")?;
        assert_eq!(refused.details()["member"], json!("direct"));
        // A claim that says nothing is not a claim: the gate sentence is what a
        // surface built on the selection repeats, so an empty one is refused
        // rather than carried as an empty string.
        let mut unclaimed = answer();
        if let Some(object) = unclaimed.as_object_mut() {
            object.insert("claim".to_owned(), json!(""));
        }
        let refused = TestMap::of("x", GraphAnswer::Answered(unclaimed))
            .err()
            .ok_or("an empty claim is refused")?;
        assert_eq!(refused.details()["member"], json!("claim"));
        Ok(())
    }

    #[test]
    fn test_map_adds_exactly_two_members_to_a_mapped_answer() -> TestResult {
        // The rows are the graph's, so the only thing this module may write is
        // which symbol was asked about and which state the answer is in.
        let graph = answer();
        let map = TestMap::of("Counter::increment", GraphAnswer::Answered(graph.clone()))?;
        let value = map.to_json();
        let before = graph.as_object().ok_or("the fixture is an object")?;
        let after = value.as_object().ok_or("the answer is an object")?;
        assert_eq!(after.len(), before.len() + 2, "{value}");
        for (member, original) in before {
            assert_eq!(&after[member], original, "`{member}` was rewritten");
        }
        assert_eq!(value["symbol"], json!("Counter::increment"));
        assert_eq!(value["state"], json!(MAPPED));
        assert!(value.get("reason").is_none(), "a mapped answer needs none");
        assert_eq!(
            map.claim(),
            Some("A subset for iteration; the merge gate runs the full suite.")
        );
        Ok(())
    }
}
