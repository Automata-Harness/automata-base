//! The properties the item names, and the review findings that sharpened them.
//!
//! Each test drives the public API the way the daemon will: build a ladder,
//! build a request, run an engine, read the transcript.

use std::cell::{Cell, RefCell};

use replen_base::replen_decide::{
    Attempt, DecisionError, Engine, LiveSource, Mode, Precondition, Proposal, ProposalError,
    ProposalModel, Recorded, Recorder, Requirement, RetryBudget, RetryBudgetError, Review,
    ValidatedBy, Validator, Violations,
};
use replen_base::replen_policy::{
    Action, ActionName, ActionSpec, Budget, Check, Context, DecisionRequest, Event, HumanRung,
    ModelRung, Outcome, Permissions, PolicySet, Question, Reason, RequestId, Rule, RuleThen, State,
    Tag, Target, When,
};

type Fallible = Result<(), Box<dyn std::error::Error>>;
type Fallible2 = Result<bool, Box<dyn std::error::Error>>;

fn name(text: &str) -> Result<ActionName, Box<dyn std::error::Error>> {
    Ok(ActionName::parse(text)?)
}

fn tag(text: &str) -> Result<Tag, Box<dyn std::error::Error>> {
    Ok(Tag::parse(text)?)
}

fn target(text: &str) -> Result<Target, Box<dyn std::error::Error>> {
    Ok(Target::parse(text)?)
}

/// A request with a closed set of three actions and a mandatory default.
fn request() -> Result<DecisionRequest, Box<dyn std::error::Error>> {
    let skip = ActionSpec::new(name("tool.skip")?).costing(0);
    Ok(DecisionRequest::builder(
        RequestId::parse("req_1")?,
        tag("tool.select")?,
        skip.act(target("none")?),
    )
    .allow(
        ActionSpec::new(name("tool.read")?)
            .requiring("fs.read")
            .costing(10),
    )
    .allow(
        ActionSpec::new(name("tool.write")?)
            .requiring("fs.write")
            .costing(50),
    )
    .allow(ActionSpec::new(name("tool.skip")?).costing(0))
    .evidence(replen_base::replen_policy::Evidence::new(
        replen_base::replen_policy::EvidenceId::parse("ev-1")?,
        "the tool list",
    ))
    .evidence(replen_base::replen_policy::Evidence::new(
        replen_base::replen_policy::EvidenceId::parse("ev-2")?,
        "the failing gate",
    ))
    .build()?)
}

/// Authority and budget for everything a proposal needs.
fn roomy() -> Context {
    Context::new(
        State::new().with("gate", "green").with("tree", "clean"),
        Permissions::new().allow("fs.read").allow("fs.write"),
        Budget::new(100),
    )
}

/// No write authority, almost no budget, and the gate is not green.
fn tight() -> Context {
    Context::new(
        State::new().with("gate", "offline").with("tree", "dirty"),
        Permissions::new().allow("fs.read"),
        Budget::new(5),
    )
}

fn event() -> Result<Event, Box<dyn std::error::Error>> {
    Ok(Event::new(tag("tool.requested")?))
}

fn read_proposal() -> Result<Proposal, Box<dyn std::error::Error>> {
    Ok(Proposal::new(
        name("tool.read")?,
        target("crates/replen-decide")?,
        "the item names this crate",
        0.9,
    )
    .with_evidence(vec![replen_base::replen_policy::EvidenceId::parse("ev-1")?]))
}

/// A model that answers from a script, counts its calls, and records what each
/// attempt was told.
struct Scripted {
    script: Vec<Result<Proposal, ProposalError>>,
    calls: Cell<u32>,
    told: RefCell<Vec<usize>>,
}

impl Scripted {
    const fn new(script: Vec<Result<Proposal, ProposalError>>) -> Self {
        Self {
            script,
            calls: Cell::new(0),
            told: RefCell::new(Vec::new()),
        }
    }

    /// How many times the model was asked.
    const fn calls(&self) -> u32 {
        self.calls.get()
    }

    /// How many violations each attempt was handed.
    fn told(&self) -> Vec<usize> {
        self.told.borrow().clone()
    }
}

impl ProposalModel for Scripted {
    fn propose(&self, attempt: &Attempt<'_>) -> Result<Proposal, ProposalError> {
        self.calls.set(self.calls.get() + 1);
        self.told.borrow_mut().push(attempt.previous().len());
        let index = attempt.attempt().saturating_sub(1) as usize;
        self.script.get(index).map_or_else(
            || {
                Err(ProposalError::Model {
                    detail: String::from("the script ran out"),
                })
            },
            Clone::clone,
        )
    }
}

// ---------------------------------------------------------------- blocking

#[test]
fn replay_never_calls_model() -> Fallible {
    let request = request()?;
    let policies = PolicySet::new().with(ModelRung::new(request));
    let validator = Validator::new();
    let event = event()?;

    // A live run, recorded through the recorder so the key is the body the
    // engine actually presented.
    let live_source = LiveSource::new(Recorder::new(Scripted::new(vec![Ok(read_proposal()?)])));
    let live = Engine::live(&live_source, &policies, &validator, RetryBudget::default());
    assert_eq!(live.mode(), Mode::Live);
    let live_decision = live.run(&roomy(), &event)?;
    assert!(live_decision.asked_model());
    let model_calls = live_source.model().model().calls();
    assert_eq!(model_calls, 1);

    // The replay is handed the recording, and there is no other argument that
    // could make it reach a model: `Engine::replay` takes a `&Recorded` and
    // `ProposalSource` is sealed. The compile-fail doctests in `engine.rs`
    // pin the two wrong pairings.
    let recording = live_source.model().recorded();
    let replay = Engine::replay(&recording, &policies, &validator, RetryBudget::default());
    assert_eq!(replay.mode(), Mode::Replay);
    let replayed = replay.run(&roomy(), &event)?;

    assert_eq!(
        replayed.events(),
        live_decision.events(),
        "the replayed transcript must be the recorded one, step for step"
    );
    assert_eq!(replayed.outcome(), live_decision.outcome());
    assert_eq!(replayed.attempts(), live_decision.attempts());
    assert_eq!(
        live_source.model().model().calls(),
        model_calls,
        "the replay must not have asked the model again"
    );
    Ok(())
}

#[test]
fn a_replay_with_no_recording_is_a_typed_error() -> Fallible {
    let request = request()?;
    let policies = PolicySet::new().with(ModelRung::new(request));
    let validator = Validator::new();
    let empty = Recorded::new();
    let engine = Engine::replay(&empty, &policies, &validator, RetryBudget::default());

    let run = engine.run(&roomy(), &event()?);
    assert!(
        matches!(run, Err(DecisionError::NotRecorded { attempt: 1, .. })),
        "unexpected: {run:?}"
    );
    Ok(())
}

// ---------------------------------------------------------------- finding 1

#[test]
fn a_failed_replay_keeps_its_partial_transcript() -> Fallible {
    // Probe D: attempt 1 recorded and invalid, attempt 2 missing. The run fails,
    // and the transcript of what did happen must come back with the failure.
    let request = request()?;
    let policies = PolicySet::new().with(ModelRung::new(request.clone()));
    let validator = Validator::new();

    let mut recording = Recorded::new();
    // The recording has to be filed under the body the engine presents, which
    // carries the facts of the context in force at decide time.
    let presented = request.with_state(roomy().state().clone());
    let bad = Proposal::new(name("tool.delete")?, target("crates/x")?, "delete it", 0.5);
    recording = recording.record(&presented, 1, bad)?;

    let engine = Engine::replay(&recording, &policies, &validator, RetryBudget::new(3)?);
    let run = engine.run(&roomy(), &event()?);

    let error = match run {
        Err(error) => error,
        Ok(decision) => panic!("a missing second attempt was accepted: {decision:?}"),
    };
    assert!(
        matches!(error, DecisionError::NotRecorded { attempt: 2, .. }),
        "unexpected: {error:?}"
    );
    let kinds: Vec<&str> = error
        .events()
        .iter()
        .map(replen_base::replen_decide::DecisionEvent::kind)
        .collect();
    assert_eq!(
        kinds,
        [
            "decision.requested",
            "decision.proposed",
            "decision.validated",
        ],
        "a failure must carry the facts of the attempts that did happen"
    );
    Ok(())
}

// ---------------------------------------------------------------- finding 2

#[test]
fn a_malformed_proposal_consumes_an_attempt() -> Fallible {
    // Probe E: malformed JSON is the most common model failure. It must consume
    // an attempt and hand the parse complaint to the next one, not jump to the
    // default after one call.
    let request = request()?;
    let policies = PolicySet::new().with(ModelRung::new(request));
    let validator = Validator::new();
    let scripted = Scripted::new(vec![
        Err(ProposalError::Malformed {
            detail: String::from("expected value at line 1 column 1"),
        }),
        Ok(read_proposal()?),
    ]);
    let source = LiveSource::new(scripted);
    let engine = Engine::live(&source, &policies, &validator, RetryBudget::new(1)?);

    let decision = engine.run(&roomy(), &event()?)?;
    assert_eq!(
        decision.attempts(),
        2,
        "the malformed answer used attempt 1"
    );
    assert_eq!(source.model().calls(), 2);
    assert_eq!(
        source.model().told(),
        [0, 1],
        "the retry must be told the parse complaint"
    );
    assert_eq!(
        decision.action().map(|action| action.name().as_str()),
        Some("tool.read"),
        "the retry's valid answer must be taken"
    );
    let malformed = decision
        .events()
        .iter()
        .filter_map(|step| match step {
            replen_base::replen_decide::DecisionEvent::Validated(validation) => Some(validation),
            _ => None,
        })
        .find(|validation| !validation.is_accepted());
    let violations = malformed.map_or_else(
        || panic!("the malformed attempt left no violation in the transcript"),
        replen_base::replen_decide::Validation::violations,
    );
    assert_eq!(violations.codes().next(), Some("schema.malformed"));
    assert_eq!(
        violations
            .as_slice()
            .first()
            .map(replen_base::replen_decide::Violation::check),
        Some(Check::Schema)
    );
    Ok(())
}

#[test]
fn a_malformed_proposal_that_never_improves_escalates() -> Fallible {
    let request = request()?;
    let policies = PolicySet::new().with(ModelRung::new(request));
    let validator = Validator::new();
    let malformed = || {
        Err(ProposalError::Malformed {
            detail: String::from("expected value at line 1 column 1"),
        })
    };
    let scripted = Scripted::new(vec![malformed(), malformed()]);
    let source = LiveSource::new(scripted);
    let engine = Engine::live(&source, &policies, &validator, RetryBudget::new(1)?);

    let decision = engine.run(&roomy(), &event()?)?;
    assert_eq!(decision.attempts(), 2);
    assert!(
        matches!(decision.outcome(), Outcome::NeedsHuman(_)),
        "two unparseable answers must go to a person"
    );
    Ok(())
}

// ---------------------------------------------------------------- finding 3

#[test]
fn path_containment_compares_components() -> Fallible {
    let spec = ActionSpec::new(name("tool.write")?).requiring("fs.write");
    let under = Precondition::new(
        "target.under",
        Requirement::TargetUnder {
            prefix: String::from("crates/replen-core"),
        },
    );
    let context = roomy();
    let holds = |path: &str| -> Fallible2 { Ok(under.holds(&context, &spec.act(target(path)?))) };

    assert!(holds("crates/replen-core")?);
    assert!(holds("crates/replen-core/src/lib.rs")?);
    assert!(
        !holds("crates/replen-core/../../../etc/passwd")?,
        "climbing out of the directory is not containment"
    );
    assert!(
        !holds("crates/replen-corex")?,
        "a shared string prefix is not containment"
    );
    assert!(
        !holds("/crates/replen-core/x")?,
        "an absolute path is not under a relative prefix"
    );
    assert!(
        holds("crates//replen-core/./src")?,
        "a redundant separator is normalised"
    );
    assert!(!holds("docs/wiki/x")?);
    Ok(())
}

#[test]
fn an_empty_containment_prefix_contains_nothing() -> Fallible {
    let spec = ActionSpec::new(name("tool.read")?);
    let empty = Precondition::new(
        "target.under",
        Requirement::TargetUnder {
            prefix: String::new(),
        },
    );
    assert!(!empty.holds(&roomy(), &spec.act(target("crates/x")?)));
    Ok(())
}

// ---------------------------------------------------------------- finding 4

#[test]
fn invalid_proposal_rejected() -> Fallible {
    // Five things are wrong at once, and all five must come back, in the order
    // SPEC.md section 4 names the checks.
    let request = request()?;
    let validator = Validator::new().require(Precondition::new(
        "precondition.gate_green",
        Requirement::FactEquals {
            key: String::from("gate"),
            value: String::from("green"),
        },
    ));
    let policies = PolicySet::new().with(ModelRung::new(request.clone()));
    let context = tight();
    let event = event()?;
    let review = Review::new(&request, &context, &event, &policies);
    let proposal = Proposal::new(
        name("tool.write")?,
        target("crates/replen-policy")?,
        "because",
        2.5,
    )
    .with_evidence(vec![replen_base::replen_policy::EvidenceId::parse("ev-9")?]);

    let refused = validator.check_proposal(&review, &proposal);
    let violations = match refused {
        Err(violations) => violations,
        Ok(validated) => panic!("an invalid proposal was accepted: {validated:?}"),
    };

    let codes: Vec<&str> = violations.codes().collect();
    assert_eq!(
        codes,
        [
            "precondition.gate_green",
            "permission.denied",
            "budget.exhausted",
            "invariant.evidence_unknown",
            "invariant.confidence_out_of_range",
        ],
        "every violation must be listed, in check order"
    );
    assert_eq!(violations.len(), 5);
    Ok(())
}

#[test]
fn the_violation_order_is_the_documented_order_across_a_schema_violation() -> Fallible {
    // A schema violation is discovered first, before the spec can be resolved,
    // and must still be reported after every check that ranks below it. Here
    // nothing ranks below schema except the invariants, which is all that is
    // knowable about an action the request does not allow.
    let request = request()?;
    let policies = PolicySet::new().with(ModelRung::new(request.clone()));
    let context = tight();
    let event = event()?;
    let review = Review::new(&request, &context, &event, &policies);
    let proposal = Proposal::new(name("tool.delete")?, target("crates/x")?, "delete it", 9.0);

    let violations = match Validator::new().check_proposal(&review, &proposal) {
        Err(violations) => violations,
        Ok(validated) => panic!("an unknown action was accepted: {validated:?}"),
    };
    let checks: Vec<Check> = violations
        .as_slice()
        .iter()
        .map(replen_base::replen_decide::Violation::check)
        .collect();
    assert_eq!(checks, [Check::Schema, Check::Invariant], "{violations}");
    let codes: Vec<&str> = violations.codes().collect();
    assert_eq!(
        codes,
        [
            "schema.action_not_allowed",
            "invariant.confidence_out_of_range"
        ]
    );
    Ok(())
}

#[test]
fn violations_are_reported_in_check_order() -> Fallible {
    // The checks *run* in the order the code needs them: the spec is resolved,
    // then the ladder's own answer is compared against the proposal, then the
    // action's preconditions, permission and budget. Discovery order is
    // therefore policy first and preconditions after, while the list a caller
    // reads must be the order SPEC.md section 4 names them.
    let request = request()?;
    let spec = ActionSpec::new(name("tool.read")?)
        .requiring("fs.read")
        .costing(10);
    let rule = Rule::new(
        "reads are allowed",
        When::Kind(tag("tool.requested")?),
        RuleThen::Determine(spec.act(target("crates/replen-decide")?)),
    );
    let policies = PolicySet::new()
        .with(rule)
        .with(ModelRung::new(request.clone()));
    let validator = Validator::new().require(Precondition::new(
        "precondition.gate_green",
        Requirement::FactEquals {
            key: String::from("gate"),
            value: String::from("green"),
        },
    ));
    let context = tight();
    let event = event()?;
    let review = Review::new(&request, &context, &event, &policies);

    // The model proposes a write: the rule would have read, the gate is not
    // green, fs.write is not granted, and 50 does not fit in the 5 left.
    let proposal = Proposal::new(name("tool.write")?, target("crates/x")?, "write it", 0.9)
        .with_evidence(vec![replen_base::replen_policy::EvidenceId::parse("ev-1")?]);
    let violations = match validator.check_proposal(&review, &proposal) {
        Err(violations) => violations,
        Ok(validated) => panic!("an impossible proposal was accepted: {validated:?}"),
    };

    let checks: Vec<Check> = violations
        .as_slice()
        .iter()
        .map(replen_base::replen_decide::Violation::check)
        .collect();
    assert_eq!(
        checks,
        [
            Check::Precondition,
            Check::Policy,
            Check::Permission,
            Check::Budget,
        ],
        "the list must be in the documented order, not discovery order: {violations}"
    );
    Ok(())
}

#[test]
fn a_violation_list_sorts_into_check_order_and_keeps_discovery_order() {
    let mut violations = Violations::new();
    violations.push(replen_base::replen_decide::Violation::new(
        Check::Invariant,
        "i.1",
        "first",
    ));
    violations.push(replen_base::replen_decide::Violation::new(
        Check::Schema,
        "s.1",
        "second",
    ));
    violations.push(replen_base::replen_decide::Violation::new(
        Check::Invariant,
        "i.2",
        "third",
    ));
    violations.push(replen_base::replen_decide::Violation::new(
        Check::Precondition,
        "p.1",
        "fourth",
    ));
    violations.sort_by_check();
    let codes: Vec<&str> = violations.codes().collect();
    assert_eq!(codes, ["p.1", "s.1", "i.1", "i.2"]);
}

#[test]
fn a_violation_list_sorts_every_check_into_the_documented_order() {
    // The test above sorts a list that never contains Budget and Schema
    // together, so it cannot tell a sort by the derived `Ord` from a sort by
    // `Check::ALL` while the two agree. This one puts all six in reverse and
    // asserts the whole documented order.
    let mut violations = Violations::new();
    for check in [
        Check::Invariant,
        Check::Schema,
        Check::Budget,
        Check::Permission,
        Check::Policy,
        Check::Precondition,
    ] {
        violations.push(replen_base::replen_decide::Violation::new(
            check,
            check.as_wire(),
            "x",
        ));
    }
    violations.sort_by_check();
    let got: Vec<&str> = violations.codes().collect();
    let want: Vec<&str> = Check::ALL.iter().map(|check| check.as_wire()).collect();
    assert_eq!(got, want);
}

#[test]
fn a_blank_rationale_is_a_refused_proposal() -> Fallible {
    // The JSON schema's `minLength: 1` lets a string of spaces through, so the
    // validator is the only thing between a model and an audit line that says
    // nothing. Every kind of blank must be refused with the invariant code.
    let request = request()?;
    let policies = PolicySet::new().with(ModelRung::new(request.clone()));
    let context = roomy();
    let event = event()?;
    let review = Review::new(&request, &context, &event, &policies);
    for rationale in ["", " ", "   ", "\t", "\n  \n"] {
        let proposal = Proposal::new(
            name("tool.read")?,
            target("crates/replen-decide")?,
            rationale,
            0.9,
        )
        .with_evidence(vec![replen_base::replen_policy::EvidenceId::parse("ev-1")?]);
        let violations = match Validator::new().check_proposal(&review, &proposal) {
            Err(violations) => violations,
            Ok(validated) => {
                panic!("a blank rationale ({rationale:?}) was accepted: {validated:?}")
            }
        };
        let codes: Vec<&str> = violations.codes().collect();
        assert_eq!(
            codes,
            ["invariant.rationale_empty"],
            "rationale {rationale:?}: {violations}"
        );
    }
    Ok(())
}

#[test]
fn a_rejecting_rule_is_a_policy_violation() -> Fallible {
    // The validator's side of the determinism boundary: a proposal may not
    // override a ladder that has already refused the decision.
    let request = request()?;
    let policies = PolicySet::new().with(Rule::new(
        "read only",
        When::Kind(tag("tool.requested")?),
        RuleThen::Reject(Reason::new("policy.forbidden", "this session is read only")),
    ));
    let context = roomy();
    let event = event()?;
    let review = Review::new(&request, &context, &event, &policies);
    let violations = match Validator::new().check_proposal(&review, &read_proposal()?) {
        Err(violations) => violations,
        Ok(validated) => panic!("a refused decision was proposed anyway: {validated:?}"),
    };
    assert_eq!(violations.codes().collect::<Vec<_>>(), ["policy.refused"]);
    assert_eq!(
        violations
            .as_slice()
            .first()
            .map(replen_base::replen_decide::Violation::check),
        Some(Check::Policy)
    );
    Ok(())
}

#[test]
fn a_human_rung_is_a_policy_violation() -> Fallible {
    // A rung that hands the question to a person outranks the model, so a
    // proposal against it is refused with the human's code.
    let request = request()?;
    let policies = PolicySet::new().with(HumanRung::new(Question::new(
        "which action?",
        vec![String::from("tool.read")],
        Reason::new("tool.select", "a person decides this one"),
    )));
    let context = roomy();
    let event = event()?;
    let review = Review::new(&request, &context, &event, &policies);
    let violations = match Validator::new().check_proposal(&review, &read_proposal()?) {
        Err(violations) => violations,
        Ok(validated) => panic!("a human decision was proposed away: {validated:?}"),
    };
    assert_eq!(
        violations.codes().collect::<Vec<_>>(),
        ["policy.human_required"]
    );
    assert_eq!(
        violations
            .as_slice()
            .first()
            .map(replen_base::replen_decide::Violation::check),
        Some(Check::Policy)
    );
    Ok(())
}

#[test]
fn a_proposal_that_matches_the_ruling_is_not_a_policy_violation() -> Fallible {
    // The other half of `policy.deterministic_rung`: a proposal that agrees
    // with the rung is the ladder's own answer, not an override, and must not
    // be refused for agreeing.
    let request = request()?;
    let spec = ActionSpec::new(name("tool.read")?)
        .requiring("fs.read")
        .costing(10);
    let rule = Rule::new(
        "reads are allowed",
        When::Kind(tag("tool.requested")?),
        RuleThen::Determine(spec.act(target("crates/replen-decide")?)),
    );
    let policies = PolicySet::new()
        .with(rule)
        .with(ModelRung::new(request.clone()));
    let context = roomy();
    let event = event()?;
    let review = Review::new(&request, &context, &event, &policies);
    let validated = match Validator::new().check_proposal(&review, &read_proposal()?) {
        Ok(validated) => validated,
        Err(violations) => panic!("an agreeing proposal was refused: {violations}"),
    };
    assert_eq!(validated.action().name().as_str(), "tool.read");
    Ok(())
}

// ---------------------------------------------------------------- finding 5

#[test]
fn a_recording_is_keyed_by_the_request_body() -> Fallible {
    // The rung injects the facts into the request at decide time, so the same
    // request id under different facts is a different question. A recording
    // made under one set of facts must not answer the other.
    let request = request()?;
    let policies = PolicySet::new().with(ModelRung::new(request));
    let validator = Validator::new();

    let live_source = LiveSource::new(Recorder::new(Scripted::new(vec![Ok(read_proposal()?)])));
    let live = Engine::live(&live_source, &policies, &validator, RetryBudget::default());
    let recorded_under = roomy();
    live.run(&recorded_under, &event()?)?;
    let recording = live_source.model().recorded();
    assert_eq!(recording.len(), 1);

    // The same request id, a different state: the key differs, so the replay
    // says the recording does not describe this run.
    let replay = Engine::replay(&recording, &policies, &validator, RetryBudget::default());
    let stale = replay.run(&tight(), &event()?);
    assert!(
        matches!(stale, Err(DecisionError::NotRecorded { attempt: 1, .. })),
        "a stale recording must not answer a different body: {stale:?}"
    );

    // The same state replays.
    assert!(replay.run(&recorded_under, &event()?).is_ok());
    Ok(())
}

#[test]
fn a_recorder_keeps_the_failure_it_saw() -> Fallible {
    // A live run whose model was unreachable took the default. Recording the
    // failure is what makes the replay take the same default.
    let request = request()?;
    let policies = PolicySet::new().with(ModelRung::new(request));
    let validator = Validator::new();
    let live_source = LiveSource::new(Recorder::new(Scripted::new(vec![Err(
        ProposalError::Model {
            detail: String::from("connection refused"),
        },
    )])));
    let live = Engine::live(&live_source, &policies, &validator, RetryBudget::default());
    let context = roomy();
    let event = event()?;
    let live_decision = live.run(&context, &event)?;
    assert_eq!(
        live_decision.action().map(|action| action.name().as_str()),
        Some("tool.skip")
    );

    let recording = live_source.model().recorded();
    let replay = Engine::replay(&recording, &policies, &validator, RetryBudget::default());
    let replayed = replay.run(&context, &event)?;
    assert_eq!(replayed.events(), live_decision.events());
    assert_eq!(
        replayed.action().map(|action| action.name().as_str()),
        Some("tool.skip")
    );
    Ok(())
}

#[test]
fn a_recording_can_hold_a_failure_and_replays_the_default() -> Fallible {
    // A live run whose model was unreachable took the default. A recording of
    // that failure is what makes the replay take the same default, so
    // `record_failure` has to file the failure under the body the engine
    // presents.
    let request = request()?;
    let policies = PolicySet::new().with(ModelRung::new(request.clone()));
    let presented = request.with_state(roomy().state().clone());
    let recording = Recorded::new().record_failure(
        &presented,
        1,
        ProposalError::Model {
            detail: String::from("connection refused"),
        },
    )?;
    assert_eq!(recording.len(), 1);

    let validator = Validator::new();
    let replay = Engine::replay(&recording, &policies, &validator, RetryBudget::default());
    let decision = replay.run(&roomy(), &event()?)?;
    assert_eq!(
        decision.action().map(|action| action.name().as_str()),
        Some("tool.skip"),
        "the recorded failure must replay as the default, not as a missing entry"
    );
    assert!(
        decision.events().iter().any(|step| matches!(
            step,
            replen_base::replen_decide::DecisionEvent::Validated(validation)
                if *validation.by() == ValidatedBy::Default
        )),
        "the transcript must say the default was used"
    );
    Ok(())
}

// ---------------------------------------------------------------- the ladder

#[test]
fn an_empty_ladder_is_a_typed_undecided_error() -> Fallible {
    let policies = PolicySet::new();
    let recording = Recorded::new();
    let validator = Validator::new();
    let engine = Engine::replay(&recording, &policies, &validator, RetryBudget::default());
    match engine.run(&roomy(), &event()?) {
        Err(DecisionError::Undecided { event, events }) => {
            assert_eq!(event, "tool.requested");
            assert!(events.is_empty(), "nothing happened before the refusal");
        }
        other => panic!("an empty ladder decided something: {other:?}"),
    }
    Ok(())
}

#[test]
fn a_ladder_whose_rungs_all_decline_is_a_typed_undecided_error() -> Fallible {
    let declining = replen_base::replen_policy::FnPolicy::new(
        replen_base::replen_policy::Rung::Rule,
        "nothing to say",
        |_context, _event| Outcome::Undecided,
    );
    let policies = PolicySet::new().with(declining);
    let recording = Recorded::new();
    let validator = Validator::new();
    let engine = Engine::replay(&recording, &policies, &validator, RetryBudget::default());
    assert!(
        matches!(
            engine.run(&roomy(), &event()?),
            Err(DecisionError::Undecided { .. })
        ),
        "a declining ladder must be undecided, not a decision"
    );
    Ok(())
}

#[test]
fn a_human_rung_through_the_engine_escalates() -> Fallible {
    let question = Question::new(
        "which action?",
        vec![String::from("tool.read")],
        Reason::new("tool.select", "a person decides this one"),
    );
    let policies = PolicySet::new().with(HumanRung::new(question.clone()));
    let recording = Recorded::new();
    let validator = Validator::new();
    let engine = Engine::replay(&recording, &policies, &validator, RetryBudget::default());

    let decision = engine.run(&roomy(), &event()?)?;
    assert_eq!(decision.outcome(), &Outcome::NeedsHuman(question));
    assert_eq!(decision.attempts(), 0);
    assert!(!decision.asked_model());
    let kinds: Vec<&str> = decision
        .events()
        .iter()
        .map(replen_base::replen_decide::DecisionEvent::kind)
        .collect();
    assert_eq!(kinds, ["decision.escalated"]);
    Ok(())
}

#[test]
fn a_determined_action_that_fails_its_checks_is_escalated() -> Fallible {
    // A deterministic rung whose own action fails a check is a defect in the
    // ladder, and it must escalate named as such rather than be applied.
    let spec = ActionSpec::new(name("tool.write")?)
        .requiring("fs.write")
        .costing(50);
    let rule = Rule::new(
        "writes are allowed",
        When::Kind(tag("tool.requested")?),
        RuleThen::Determine(spec.act(target("crates/replen-policy")?)),
    );
    let policies = PolicySet::new().with(rule);
    let recording = Recorded::new();
    let validator = Validator::new();
    let engine = Engine::replay(&recording, &policies, &validator, RetryBudget::default());

    // `tight`: no `fs.write`, 5 units left, and nothing is asked of a model.
    let decision = engine.run(&tight(), &event()?)?;
    let questioned = match decision.outcome() {
        Outcome::NeedsHuman(question) => question,
        other => panic!("a rung's unchecked action was accepted: {other:?}"),
    };
    assert_eq!(questioned.reason().code(), "decision.rung_refused");
    assert!(!decision.asked_model());
    assert_eq!(decision.attempts(), 0);
    let kinds: Vec<&str> = decision
        .events()
        .iter()
        .map(replen_base::replen_decide::DecisionEvent::kind)
        .collect();
    assert_eq!(kinds, ["decision.validated", "decision.escalated"]);

    let validation = decision
        .events()
        .iter()
        .find_map(|step| match step {
            replen_base::replen_decide::DecisionEvent::Validated(validation) => Some(validation),
            _ => None,
        })
        .unwrap_or_else(|| panic!("the refusal left no validation"));
    assert!(!validation.is_accepted());
    assert!(matches!(
        validation.by(),
        ValidatedBy::Rung {
            rung: replen_base::replen_policy::Rung::Rule,
            ..
        }
    ));
    assert_eq!(
        validation.violations().codes().collect::<Vec<_>>(),
        ["permission.denied", "budget.exhausted"]
    );
    Ok(())
}

#[test]
fn a_default_that_fails_its_checks_is_escalated() -> Fallible {
    // "No model available" is a decision, not a licence to take a default the
    // context does not allow.
    let write = ActionSpec::new(name("tool.write")?)
        .requiring("fs.write")
        .costing(50);
    let request = DecisionRequest::builder(
        RequestId::parse("req_default")?,
        tag("tool.select")?,
        write.clone().act(target("crates/replen-policy")?),
    )
    .allow(write)
    .allow(ActionSpec::new(name("tool.skip")?).costing(0))
    .build()?;
    let policies = PolicySet::new().with(ModelRung::new(request));
    let unreachable = LiveSource::new(Scripted::new(vec![Err(ProposalError::Model {
        detail: String::from("connection refused"),
    })]));
    let validator = Validator::new();
    let engine = Engine::live(&unreachable, &policies, &validator, RetryBudget::default());

    let decision = engine.run(&tight(), &event()?)?;
    let questioned = match decision.outcome() {
        Outcome::NeedsHuman(question) => question,
        other => panic!("an impossible default was applied: {other:?}"),
    };
    assert_eq!(questioned.reason().code(), "decision.default_refused");
    let kinds: Vec<&str> = decision
        .events()
        .iter()
        .map(replen_base::replen_decide::DecisionEvent::kind)
        .collect();
    assert_eq!(
        kinds,
        [
            "decision.requested",
            "decision.validated",
            "decision.escalated"
        ]
    );
    let validation = decision
        .events()
        .iter()
        .find_map(|step| match step {
            replen_base::replen_decide::DecisionEvent::Validated(validation) => Some(validation),
            _ => None,
        })
        .unwrap_or_else(|| panic!("the refusal left no validation"));
    assert_eq!(*validation.by(), ValidatedBy::Default);
    assert_eq!(
        validation.violations().codes().collect::<Vec<_>>(),
        ["permission.denied", "budget.exhausted"]
    );
    Ok(())
}

// ---------------------------------------------------------------- finding 6

#[test]
fn a_retry_budget_is_itself_bounded() {
    assert!(matches!(
        RetryBudget::new(u32::MAX),
        Err(RetryBudgetError::TooMany { .. })
    ));
    assert!(matches!(
        RetryBudget::new(replen_base::replen_decide::MAX_RETRIES + 1),
        Err(RetryBudgetError::TooMany { .. })
    ));
    assert!(RetryBudget::new(replen_base::replen_decide::MAX_RETRIES).is_ok());
}

#[test]
fn a_run_never_exceeds_the_retry_budget() -> Fallible {
    let request = request()?;
    let policies = PolicySet::new().with(ModelRung::new(request));
    let validator = Validator::new();
    let bad = Proposal::new(name("tool.delete")?, target("crates/x")?, "delete it", 0.5);
    let scripted = Scripted::new(vec![
        Ok(bad.clone()),
        Ok(bad.clone()),
        Ok(bad.clone()),
        Ok(bad.clone()),
        Ok(bad),
    ]);
    let source = LiveSource::new(scripted);
    let budget = RetryBudget::new(2)?;
    let engine = Engine::live(&source, &policies, &validator, budget);

    let decision = engine.run(&roomy(), &event()?)?;
    assert_eq!(decision.attempts(), budget.attempts());
    assert_eq!(source.model().calls(), budget.attempts());
    assert!(matches!(decision.outcome(), Outcome::NeedsHuman(_)));
    Ok(())
}

// ---------------------------------------------------------------- the cycle

#[test]
fn every_request_has_a_default() -> Fallible {
    // The default is a positional argument of the builder, so a request cannot
    // be constructed without one. What is checked here is the rest: it is in
    // the closed set, and it is what an unreachable model falls back to.
    let request = request()?;
    assert!(
        request.allowed().contains(request.default().name()),
        "the default must be one of the allowed actions"
    );
    assert_eq!(request.default().name().as_str(), "tool.skip");

    let outside = ActionSpec::new(name("tool.delete")?).act(target("crates/x")?);
    let refused =
        DecisionRequest::builder(RequestId::parse("req_2")?, tag("tool.select")?, outside)
            .allow(ActionSpec::new(name("tool.read")?))
            .build();
    assert!(
        matches!(
            refused,
            Err(replen_base::replen_policy::RequestError::DefaultNotAllowed { .. })
        ),
        "a default outside the set must be refused"
    );

    // An unreachable model yields the default, not a deadlock.
    let policies = PolicySet::new().with(ModelRung::new(request));
    let unreachable = LiveSource::new(Scripted::new(vec![Err(ProposalError::Model {
        detail: String::from("connection refused"),
    })]));
    let validator = Validator::new();
    let engine = Engine::live(&unreachable, &policies, &validator, RetryBudget::default());
    let decision = engine.run(&roomy(), &event()?)?;
    assert_eq!(
        decision.action().map(|action| action.name().as_str()),
        Some("tool.skip"),
        "the default action must be taken when no model answers"
    );
    assert!(
        decision.events().iter().any(|step| matches!(
            step,
            replen_base::replen_decide::DecisionEvent::Validated(validation)
                if *validation.by() == ValidatedBy::Default
        )),
        "the transcript must say the default was used"
    );
    Ok(())
}

#[test]
fn a_deterministic_rung_never_asks_the_model() -> Fallible {
    let request = request()?;
    let spec = ActionSpec::new(name("tool.read")?)
        .requiring("fs.read")
        .costing(10);
    let rule = Rule::new(
        "reads are allowed",
        When::Kind(tag("tool.requested")?),
        RuleThen::Determine(spec.act(target("crates/replen-decide")?)),
    );
    let policies = PolicySet::new().with(rule).with(ModelRung::new(request));
    let model = Scripted::new(vec![Ok(read_proposal()?)]);
    let source = LiveSource::new(model);
    let validator = Validator::new();
    let engine = Engine::live(&source, &policies, &validator, RetryBudget::default());

    let decision = engine.run(&roomy(), &event()?)?;
    assert_eq!(
        source.model().calls(),
        0,
        "a rule answered, so nothing was asked"
    );
    assert!(!decision.asked_model());
    assert_eq!(decision.attempts(), 0);
    let kinds: Vec<&str> = decision
        .events()
        .iter()
        .map(replen_base::replen_decide::DecisionEvent::kind)
        .collect();
    assert_eq!(
        kinds,
        ["decision.validated", "decision.applied"],
        "a deterministic decision has no request and no proposal"
    );
    assert!(matches!(decision.outcome(), Outcome::Determined(_)));
    Ok(())
}

#[test]
fn a_proposal_cannot_override_a_deterministic_rung() -> Fallible {
    // Defence in depth: the engine never gets here, but a caller that validates
    // a proposal against a ladder that already decided must be told no.
    let request = request()?;
    let spec = ActionSpec::new(name("tool.read")?)
        .requiring("fs.read")
        .costing(10);
    let rule = Rule::new(
        "reads are allowed",
        When::Kind(tag("tool.requested")?),
        RuleThen::Determine(spec.act(target("crates/replen-decide")?)),
    );
    let policies = PolicySet::new()
        .with(rule)
        .with(ModelRung::new(request.clone()));
    let context = roomy();
    let event = event()?;
    let review = Review::new(&request, &context, &event, &policies);
    let proposal = Proposal::new(
        name("tool.write")?,
        target("crates/replen-policy")?,
        "the model would rather write",
        0.95,
    )
    .with_evidence(vec![replen_base::replen_policy::EvidenceId::parse("ev-2")?]);

    let refused = Validator::new().check_proposal(&review, &proposal);
    let violations = match refused {
        Err(violations) => violations,
        Ok(validated) => panic!("the rung's decision was overridden: {validated:?}"),
    };
    assert_eq!(violations.len(), 1, "{violations}");
    assert_eq!(violations.codes().next(), Some("policy.deterministic_rung"));
    Ok(())
}

#[test]
fn a_rejection_is_handed_back_in_full() -> Fallible {
    // The retry is told every violation of the previous attempt, not one.
    let request = request()?;
    let policies = PolicySet::new().with(ModelRung::new(request));
    let validator = Validator::new().require(Precondition::new(
        "precondition.gate_green",
        Requirement::FactEquals {
            key: String::from("gate"),
            value: String::from("green"),
        },
    ));
    let bad = Proposal::new(name("tool.write")?, target("crates/x")?, "because", 2.5)
        .with_evidence(vec![replen_base::replen_policy::EvidenceId::parse("ev-9")?]);
    let scripted = Scripted::new(vec![Ok(bad.clone()), Ok(bad)]);
    let source = LiveSource::new(scripted);
    let engine = Engine::live(&source, &policies, &validator, RetryBudget::new(1)?);

    let context = tight();
    let decision = engine.run(&context, &event()?)?;
    assert!(matches!(decision.outcome(), Outcome::NeedsHuman(_)));
    // Five violations: precondition, permission, budget, evidence and
    // confidence. The first attempt was told nothing, the retry was told all
    // five at once.
    let told = 5;
    assert_eq!(
        source.model().told(),
        [0, told],
        "the retry must be handed every violation of the previous attempt"
    );
    let refusals: Vec<usize> = decision
        .events()
        .iter()
        .filter_map(|step| match step {
            replen_base::replen_decide::DecisionEvent::Validated(validation) => {
                Some(validation.violations().len())
            }
            _ => None,
        })
        .collect();
    assert_eq!(refusals, [told, told], "each attempt reports all five");
    Ok(())
}

#[test]
fn the_transcript_records_every_step() -> Fallible {
    let request = request()?;
    let policies = PolicySet::new().with(ModelRung::new(request));
    let source = LiveSource::new(Scripted::new(vec![Ok(read_proposal()?)]));
    let validator = Validator::new();
    let engine = Engine::live(&source, &policies, &validator, RetryBudget::default());

    let decision = engine.run(&roomy(), &event()?)?;
    let kinds: Vec<&str> = decision
        .events()
        .iter()
        .map(replen_base::replen_decide::DecisionEvent::kind)
        .collect();
    assert_eq!(
        kinds,
        [
            "decision.requested",
            "decision.proposed",
            "decision.validated",
            "decision.applied",
        ]
    );
    for step in decision.events() {
        let body = step.body()?;
        serde_json::from_str::<serde_json::Value>(&body)?;
    }
    assert!(matches!(decision.outcome(), Outcome::Determined(_)));
    Ok(())
}

#[test]
fn an_action_outside_the_closed_set_is_a_schema_violation() -> Fallible {
    let request = request()?;
    let policies = PolicySet::new().with(ModelRung::new(request.clone()));
    let context = roomy();
    let event = event()?;
    let review = Review::new(&request, &context, &event, &policies);
    let proposal = Proposal::new(name("tool.delete")?, target("crates/x")?, "delete it", 0.5);

    let violations = match Validator::new().check_proposal(&review, &proposal) {
        Err(violations) => violations,
        Ok(validated) => panic!("an action outside the set was accepted: {validated:?}"),
    };
    assert_eq!(violations.len(), 1, "{violations}");
    assert_eq!(violations.codes().next(), Some("schema.action_not_allowed"));
    Ok(())
}

#[test]
fn a_refusal_from_a_rung_is_recorded_and_ends_the_run() -> Fallible {
    let policies = PolicySet::new().with(Rule::new(
        "writes are forbidden here",
        When::Kind(tag("tool.requested")?),
        RuleThen::Reject(replen_base::replen_policy::Reason::new(
            "policy.forbidden",
            "this session is read only",
        )),
    ));
    let recording = Recorded::new();
    let validator = Validator::new();
    let engine = Engine::replay(&recording, &policies, &validator, RetryBudget::default());

    let decision = engine.run(&roomy(), &event()?)?;
    assert!(matches!(decision.outcome(), Outcome::Rejected(_)));
    assert_eq!(decision.events().len(), 1);
    assert_eq!(
        decision
            .events()
            .first()
            .map(replen_base::replen_decide::DecisionEvent::kind),
        Some("decision.rejected")
    );
    Ok(())
}

#[test]
fn an_action_needing_more_than_the_budget_is_refused() -> Fallible {
    let request = request()?;
    let policies = PolicySet::new().with(ModelRung::new(request.clone()));
    let context = tight();
    let event = event()?;
    let review = Review::new(&request, &context, &event, &policies);
    let proposal = Proposal::new(name("tool.write")?, target("crates/x")?, "it fits", 0.9)
        .with_evidence(vec![replen_base::replen_policy::EvidenceId::parse("ev-1")?]);
    let violations = match Validator::new().check_proposal(&review, &proposal) {
        Err(violations) => violations,
        Ok(validated) => panic!("an over-budget action was accepted: {validated:?}"),
    };
    let codes: Vec<&str> = violations.codes().collect();
    assert!(codes.contains(&"budget.exhausted"), "{violations}");
    assert!(codes.contains(&"permission.denied"), "{violations}");
    Ok(())
}

#[test]
fn the_schema_of_a_request_parses_as_json() -> Fallible {
    let request = request()?;
    let schema: serde_json::Value = serde_json::from_str(&request.schema())?;
    assert_eq!(schema["type"], "object");
    let actions = &schema["properties"]["action"]["enum"];
    assert_eq!(
        actions,
        &serde_json::json!(["tool.read", "tool.skip", "tool.write"])
    );
    Ok(())
}

#[test]
fn the_schema_requires_exactly_what_the_parser_refuses_to_default() -> Fallible {
    // The schema and the parser are two renderings of one contract. A member
    // the schema requires but the parser defaults is a document the schema
    // rejects and the parser accepts, and a member the parser requires but the
    // schema omits is a document the schema invites and the parser refuses.
    // This walks both directions from the schema the request actually renders.
    let request = request()?;
    let schema: serde_json::Value = serde_json::from_str(&request.schema())?;
    let required: Vec<String> = schema["required"]
        .as_array()
        .unwrap_or_else(|| panic!("the schema has no required array"))
        .iter()
        .filter_map(|member| member.as_str().map(str::to_owned))
        .collect();
    let full = serde_json::json!({
        "action": "tool.read",
        "target": "crates/replen-decide",
        "rationale": "the item names this crate",
        "evidence": ["ev-1"],
        "confidence": 0.9,
        "expected_effects": ["the file is read"],
    });

    for member in &required {
        let mut document = full.clone();
        document
            .as_object_mut()
            .unwrap_or_else(|| panic!("the fixture is not an object"))
            .remove(member);
        assert!(
            Proposal::from_json(&document.to_string()).is_err(),
            "the schema requires `{member}` but the parser defaults it"
        );
    }

    let mut minimal = full.clone();
    let optional: Vec<String> = full
        .as_object()
        .unwrap_or_else(|| panic!("the fixture is not an object"))
        .keys()
        .filter(|member| !required.contains(member))
        .cloned()
        .collect();
    for member in optional {
        minimal
            .as_object_mut()
            .unwrap_or_else(|| panic!("the fixture is not an object"))
            .remove(&member);
    }
    assert!(
        Proposal::from_json(&minimal.to_string()).is_ok(),
        "the parser requires a member the schema does not: {minimal}"
    );
    Ok(())
}

#[test]
fn an_action_is_the_action_the_spec_described() -> Fallible {
    let spec = ActionSpec::new(name("tool.write")?)
        .requiring("fs.write")
        .costing(50);
    let action: Action = spec.act(target("crates/x")?);
    assert_eq!(action.cost(), 50);
    assert_eq!(action.capability(), Some("fs.write"));
    Ok(())
}

#[test]
fn the_engine_leaves_the_context_alone() -> Fallible {
    // "No decision path mutates state outside the event log." The engine takes
    // the context by reference and writes nothing, so the only thing a caller
    // can persist is the transcript.
    let request = request()?;
    let policies = PolicySet::new().with(ModelRung::new(request));
    let source = LiveSource::new(Scripted::new(vec![Ok(read_proposal()?)]));
    let validator = Validator::new();
    let engine = Engine::live(&source, &policies, &validator, RetryBudget::default());
    let context = roomy();
    let before = context.clone();
    let event = event()?;
    let decision = engine.run(&context, &event)?;
    assert_eq!(context, before, "the decision mutated the context");
    assert_eq!(decision.events().len(), 4);
    Ok(())
}

#[test]
fn every_decision_ends_in_the_event_that_says_how_it_ended() -> Fallible {
    let request = request()?;
    let validator = Validator::new();
    let context = roomy();
    let event = event()?;

    // Determined: the last fact is the action.
    let determined_ladder = PolicySet::new().with(ModelRung::new(request));
    let determined_source = LiveSource::new(Scripted::new(vec![Ok(read_proposal()?)]));
    let determined = Engine::live(
        &determined_source,
        &determined_ladder,
        &validator,
        RetryBudget::default(),
    )
    .run(&context, &event)?;
    assert_eq!(
        determined
            .events()
            .last()
            .map(replen_base::replen_decide::DecisionEvent::kind),
        Some("decision.applied")
    );

    // Rejected: the last fact is the refusal.
    let rejecting = PolicySet::new().with(Rule::new(
        "never",
        When::Any,
        RuleThen::Reject(replen_base::replen_policy::Reason::new(
            "policy.never",
            "no",
        )),
    ));
    let recording = Recorded::new();
    let rejected = Engine::replay(&recording, &rejecting, &validator, RetryBudget::default())
        .run(&context, &event)?;
    assert_eq!(
        rejected
            .events()
            .last()
            .map(replen_base::replen_decide::DecisionEvent::kind),
        Some("decision.rejected")
    );

    // Escalated: the last fact is the question.
    let bad = Proposal::new(name("tool.delete")?, target("crates/x")?, "delete it", 0.5);
    let escalating_source = LiveSource::new(Scripted::new(vec![Ok(bad.clone()), Ok(bad)]));
    let escalating = Engine::live(
        &escalating_source,
        &determined_ladder,
        &validator,
        RetryBudget::new(1)?,
    )
    .run(&context, &event)?;
    assert_eq!(
        escalating
            .events()
            .last()
            .map(replen_base::replen_decide::DecisionEvent::kind),
        Some("decision.escalated")
    );
    Ok(())
}
