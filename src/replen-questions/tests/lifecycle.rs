//! The three properties the item is reviewed on, end to end.
//!
//! `A6.10`'s evidence line is one sentence with three clauses: two identical
//! questions merge into one, a policy rule answers without the user, and a
//! worker cannot open a user question. Each has a test here, and the restart
//! test is the one that says what an unanswered question does over a process
//! boundary: it is written to a log under `/tmp/opencode`, read back from
//! nothing but those bytes, and it is still open, still blocking, and still
//! naming the run it blocks.

use std::fs;

use replen_base::replen_core::RunId;
use replen_base::replen_questions::{
    AcpRequest, AskAuthority, Inbox, PlanAsker, Policy, Presence, QuestionDraft, QuestionError,
    QuestionEvent, QuestionId, QuestionKind, QuestionMode, Route, Rule, State, Surface, Surfaces,
    Triage, When, WorkerReport,
};
use replen_base::replen_roles::{Role, RoleId};
use replen_base::replen_testkit::TempDir;

type Fallible = Result<(), Box<dyn std::error::Error>>;

fn role(id: RoleId) -> Result<Role, Box<dyn std::error::Error>> {
    Ok(Role::of(id)?)
}

fn orchestrator() -> Result<AskAuthority<PlanAsker>, Box<dyn std::error::Error>> {
    Ok(AskAuthority::<PlanAsker>::of(&role(RoleId::Plan)?)?)
}

fn draft(kind: QuestionKind, text: &str, mode: QuestionMode) -> QuestionDraft {
    let draft = QuestionDraft::new(kind, text, mode);
    draft
        .with_choice("do it", "the decision is recorded")
        .with_choice("leave it", "nothing changes")
        .recommending(0)
        .with_evidence("SPEC.md section 4 - rung 5 is a human decision")
}

/// A blocking question, asked once, is still open and still blocking after the
/// log is written to disk and read back into a fresh process's inbox.
#[test]
fn an_unanswered_question_survives_a_restart() -> Fallible {
    let fixture = TempDir::new("questions-restart")?;
    let log = fixture.join("questions.jsonl");
    let run = RunId::generate();

    // Process one: ask, and append the facts to the log.
    let authority = orchestrator()?;
    let triage = Triage::without_policy();
    let route = triage.route(
        &Inbox::empty(),
        &authority,
        draft(
            QuestionKind::BudgetTopUp,
            "raise the capacity?",
            QuestionMode::Blocking,
        )
        .for_run(run),
        1_000,
    )?;
    assert_eq!(route.decision(), "ask_user");
    let mut lines = Vec::new();
    for event in route.events() {
        lines.push(event.to_line()?);
    }
    fs::write(&log, lines.join("\n") + "\n")?;

    // Process two: nothing in memory, only the bytes on disk.
    let text = fs::read_to_string(&log)?;
    let events: Vec<QuestionEvent> = text
        .lines()
        .map(QuestionEvent::from_line)
        .collect::<Result<_, _>>()?;
    assert_eq!(events.len(), 1, "an ask is one fact");
    let inbox = Inbox::replay(events)?;

    // The question is still open, still blocking, and the run it blocks is
    // named: a blocked run that looks slow is the outcome this prevents.
    assert_eq!(inbox.state(QuestionId::first()), Some(State::Open));
    assert_eq!(inbox.blocking().len(), 1);
    assert_eq!(inbox.blocked_runs(), vec![run]);
    let question = inbox.question(QuestionId::first());
    assert_eq!(
        question.map(replen_base::replen_questions::Question::asker),
        Some(RoleId::Plan)
    );
    assert_eq!(question.map(|q| q.choices().len()), Some(2));
    assert_eq!(
        question.and_then(|q| q.recommended().map(|c| c.label.as_str())),
        Some("do it"),
        "the recommendation survives too"
    );
    // And it still has not expired: no clock is read and no fact has moved it.
    assert_eq!(inbox.len(), 1);
    assert_eq!(inbox.open().len(), 1);
    Ok(())
}

/// The same log, folded twice, is the same inbox: replay is deterministic.
#[test]
fn replaying_the_same_log_twice_gives_the_same_inbox() -> Fallible {
    let authority = orchestrator()?;
    let triage = Triage::new(Policy::new([Rule::answering(
        "always",
        When::Kind(QuestionKind::RiskAcceptance),
        1,
    )]));
    let route = triage.route(
        &Inbox::empty(),
        &authority,
        draft(
            QuestionKind::RiskAcceptance,
            "accept?",
            QuestionMode::Blocking,
        ),
        1_000,
    )?;
    let lines: Vec<String> = route
        .events()
        .iter()
        .map(QuestionEvent::to_line)
        .collect::<Result<_, _>>()?;
    let events: Vec<QuestionEvent> = lines
        .iter()
        .map(|line| QuestionEvent::from_line(line))
        .collect::<Result<_, _>>()?;
    let once = Inbox::replay(events.clone())?;
    let twice = Inbox::replay(events)?;
    assert_eq!(once, twice);
    assert_eq!(once.state(QuestionId::first()), Some(State::AutoAnswered));
    Ok(())
}

/// Two identical questions merge into one, and the merge is deterministic.
#[test]
fn two_identical_questions_merge_into_one() -> Fallible {
    let authority = orchestrator()?;
    let triage = Triage::without_policy();
    let mut log: Vec<QuestionEvent> = Vec::new();

    let first = triage.route(
        &Inbox::empty(),
        &authority,
        draft(
            QuestionKind::Publication,
            "publish the notes?",
            QuestionMode::Blocking,
        ),
        1_000,
    )?;
    log.extend(first.events());
    let inbox = Inbox::replay(log.clone())?;
    assert_eq!(inbox.len(), 1);

    let second = triage.route(
        &inbox,
        &authority,
        draft(
            QuestionKind::Publication,
            "publish the notes?",
            QuestionMode::Blocking,
        ),
        2_000,
    )?;
    assert!(matches!(second, Route::Merged { .. }), "{second:?}");
    log.extend(second.events());

    let merged = Inbox::replay(log.clone())?;
    assert_eq!(merged.len(), 1, "one question, not two");
    assert_eq!(
        merged
            .duplicates(QuestionId::first())
            .map(<[replen_base::replen_questions::Merge]>::len),
        Some(1),
        "the second ask is recorded on the first"
    );
    // Two replays of the same log agree about which question the second ask
    // merged into, because the lowest open id wins rather than the first one a
    // hash table happens to yield.
    assert_eq!(Inbox::replay(log)?, merged);
    Ok(())
}

/// A policy rule answers without the user, and the answer records the rule.
#[test]
fn policy_auto_answer_without_the_user() -> Fallible {
    let authority = orchestrator()?;
    let triage = Triage::new(Policy::new([Rule::answering(
        "top-up-up-to-the-deficit",
        When::Kind(QuestionKind::BudgetTopUp),
        0,
    )]));
    let route = triage.route(
        &Inbox::empty(),
        &authority,
        draft(
            QuestionKind::BudgetTopUp,
            "raise the capacity?",
            QuestionMode::Blocking,
        ),
        1_000,
    )?;
    let Route::AutoAnswered { rule, .. } = &route else {
        return Err(format!("the rule did not answer: {route:?}").into());
    };
    assert_eq!(rule, "top-up-up-to-the-deficit");
    let inbox = Inbox::replay(route.events())?;
    assert_eq!(inbox.state(QuestionId::first()), Some(State::AutoAnswered));
    let answer = inbox.answer(QuestionId::first());
    assert!(
        answer.is_some_and(|answer| answer.source.is_policy()),
        "the answer did not record that a rule gave it"
    );
    assert!(
        answer.is_some_and(|answer| !answer.rationale.is_empty()),
        "the answer recorded no rationale"
    );
    // A rule-answered question blocks nothing.
    assert_eq!(inbox.blocking().len(), 0);
    Ok(())
}

/// A worker cannot open a user question: not through the ask door, and not
/// through a report.
#[test]
fn a_worker_cannot_open_a_user_question() -> Fallible {
    let id = RoleId::Implementer;
    let worker = role(id)?;
    // The plan agent's authority is refused, by role.
    let refused = AskAuthority::<PlanAsker>::of(&worker).err();
    assert!(
        matches!(refused, Some(QuestionError::WrongRole { .. })),
        "{id} was given the plan agent's authority: {refused:?}"
    );
    // There is no expression that builds the worker's own authority: the
    // markers exist, and neither implements `Askable`. That is a compile
    // failure, so it is asserted where it can be - in the crate's
    // `compile_fail` doctests - and here by the absence of any constructor.
    assert!(!worker.asks_user(), "{id} claims it may ask");

    // A worker's material arrives as text, and the orchestrator decides.
    let report = WorkerReport::new()
        .with_suggestion(replen_base::replen_questions::Suggestion::new(
            "split the crate",
        ))
        .with_question("should the inbox live in the TUI crate?");
    assert_eq!(report.suggestions().len(), 1);
    assert_eq!(report.questions().len(), 1);
    // What it filed is a string: no id, no options, no state. Turning it into a
    // question needs the orchestrator's authority, which is where the wall is.
    assert_eq!(
        report.questions().first().map(String::as_str),
        Some("should the inbox live in the TUI crate?")
    );
    Ok(())
}

/// A blocking question surfaces in every attached client.
#[test]
fn a_blocking_question_surfaces_in_every_attached_client() -> Fallible {
    let authority = orchestrator()?;
    let triage = Triage::without_policy();
    let route = triage.route(
        &Inbox::empty(),
        &authority,
        draft(
            QuestionKind::Permission,
            "allow the write?",
            QuestionMode::Blocking,
        ),
        1_000,
    )?;
    let inbox = Inbox::replay(route.events())?;
    let question = inbox
        .blocking()
        .first()
        .copied()
        .ok_or("the blocking question did not reach the inbox")?;

    // Both clients attached: the editor's permission request and the inbox.
    let both = Surfaces::with_acp();
    assert_eq!(
        both.route(question),
        vec![Surface::AcpPermission, Surface::Inbox]
    );
    // The editor's half is a real request, with the options and the
    // recommendation the inbox shows.
    let request = replen_base::replen_questions::surface::request(question);
    assert_eq!(
        request.method,
        replen_base::replen_questions::surface::REQUEST_PERMISSION
    );
    assert_eq!(request.choices, 2);
    assert_eq!(
        request.params.get("recommended").and_then(|v| v.as_str()),
        Some(AcpRequest::option_id(0).as_str())
    );
    // And the view a TUI draws puts it first, because it blocks.
    let view = inbox.view(5_000);
    assert_eq!(view.blocking.len(), 1);
    assert_eq!(
        view.blocking.first().map(|waiting| waiting.waited_ms),
        Some(4_000)
    );
    assert_eq!(view.waiting.len(), 0);
    Ok(())
}

/// A configuration with no surface is refused rather than asked into the void.
#[test]
fn a_question_with_no_surface_is_a_configuration_defect() {
    assert_eq!(
        Surfaces::new(Presence::Absent, Presence::Absent),
        Err(QuestionError::NoSurface)
    );
}
