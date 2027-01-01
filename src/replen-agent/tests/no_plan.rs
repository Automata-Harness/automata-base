//! A task, the turn loop, and no board.
//!
//! # The other half of "the plan agent is not required"
//!
//! `replen-roles` proves the declaration side: a session whose main agent is the
//! implementer has no board and no work item to ask for. This file proves the
//! half that runs, and it is the half a reviewer can watch: the same loop, over
//! the same budget, dispatches the same tools, and answers - with no plan, no
//! item, no review and no merge anywhere in the run.
//!
//! Three properties:
//!
//! 1. [`a_task_runs_to_an_answer_with_no_board_in_the_loop`] runs a request end
//!    to end: the model asks for a tool, the tool runs, the model answers, and
//!    every model call is settled against the ledger. The transcript is exactly
//!    what the caller put in plus the turns - the loop injects no board, no item
//!    and no workflow.
//! 2. [`two_sessions_run_on_one_loop`] is the item's "two sessions, same
//!    binary": a session whose prompt is a board and a session whose prompt is a
//!    task are the *same run* from the loop's point of view.
//! 3. [`the_turn_loop_names_no_role_and_no_workflow`] pins that structurally, in
//!    the style `replen-roles`' `no_write_door.rs` uses: the loop's own source
//!    names no role and no board, so there is nothing for it to match on.

#[path = "support/no_plan.rs"]
mod support;

use std::error::Error;
use std::path::{Path, PathBuf};

use replen_base::replen_agent::{
    Agent, FakeClock,
    testing::{Reply, ScriptedTools},
};
use replen_base::replen_provider::{Conversation, Role, ToolDefinition};
use serde_json::json;
use support::{MODEL, answer_with_usage, ledger, provider_bodies, tool_turn_with_usage, who};

type Fallible = Result<(), Box<dyn Error>>;

/// The `repl` tool, with a schema that requires `code`.
fn repl() -> ToolDefinition {
    ToolDefinition::new("repl", "run python").with_parameters(json!({
        "type": "object",
        "properties": { "code": { "type": "string" } },
        "required": ["code"],
        "additionalProperties": false
    }))
}

/// The system prompt a session with no plan carries: a task, and a worktree.
///
/// It is the implementer's prompt in miniature, and the point of the test is
/// that nothing else is needed - no plan, no item id, no board.
const TASK: &str = "You are the implementer for this session. You implement what \
                    you are asked to, in this workspace, and you report what you did.";

/// The system prompt a plan-shaped session carries.
const BOARD: &str = "You are the plan agent for this session. You turn a milestone \
                     into work items and keep the plan honest.";

#[test]
fn a_task_runs_to_an_answer_with_no_board_in_the_loop() -> Fallible {
    let provider = provider_bodies(vec![
        tool_turn_with_usage(
            &[("call_1", "repl", "{\"code\":\"rename('foo', 'bar')\"}")],
            1_000,
            100,
        ),
        answer_with_usage("renamed `foo` to `bar` in src/lib.rs", 1_000, 50),
    ]);
    let tools = ScriptedTools::new(vec![repl()], vec![Reply::text("ok")]);
    let ledger = ledger(4, 250_000)?;
    let clock = FakeClock::zero();

    let agent = Agent::new(&provider, &ledger, &clock, who()?, MODEL).with_tools(&tools);
    let mut conversation = Conversation::new();
    conversation.system(TASK);
    conversation.user("rename `foo` to `bar` in src/lib.rs");
    let run = agent.run(&mut conversation)?;

    // The task is implemented: the model used its tool and answered.
    assert!(
        run.stop().is_answer(),
        "the run did not answer: {:?}",
        run.stop()
    );
    assert_eq!(run.turn_count(), 2);
    assert_eq!(run.tool_calls(), 1);
    assert_eq!(tools.called(), vec![String::from("call_1")]);

    // The budget applied to every model call, which is what "the turn loop and
    // the budget still apply" means for a session with no workflow.
    assert!(run.weighted() > 0, "the run spent nothing");
    for turn in run.turns() {
        assert!(
            turn.settlement().is_some(),
            "model call {} was never settled",
            turn.call()
        );
    }
    assert_eq!(ledger.snapshot().live, 0, "a reservation was left open");

    // And the transcript is the caller's messages plus the turns: the loop
    // injected no board, no item and no workflow of its own.
    let roles: Vec<Role> = conversation
        .messages()
        .iter()
        .map(|message| message.role)
        .collect();
    assert_eq!(
        roles,
        vec![
            Role::System,
            Role::User,
            Role::Assistant,
            Role::Tool,
            Role::Assistant
        ],
        "the loop added a message of its own"
    );
    let asked = conversation
        .messages()
        .get(1)
        .map(|message| message.content.text());
    assert_eq!(
        asked.as_deref(),
        Some("rename `foo` to `bar` in src/lib.rs"),
        "the request is the whole brief"
    );
    Ok(())
}

#[test]
fn two_sessions_run_on_one_loop() -> Fallible {
    // The same loop, the same script, two sessions. What differs is the system
    // prompt the caller put in the conversation, and nothing else: the loop does
    // not read it, branch on it, or ask which workflow it is running.
    let mut facts = Vec::new();
    for system in [TASK, BOARD] {
        let provider = provider_bodies(vec![
            tool_turn_with_usage(&[("call_1", "repl", "{\"code\":\"1+1\"}")], 1_000, 100),
            answer_with_usage("2", 1_000, 50),
        ]);
        let tools = ScriptedTools::new(vec![repl()], vec![Reply::text("2")]);
        let ledger = ledger(4, 250_000)?;
        let clock = FakeClock::zero();

        let agent = Agent::new(&provider, &ledger, &clock, who()?, MODEL).with_tools(&tools);
        let mut conversation = Conversation::new();
        conversation.system(system);
        conversation.user("what is 1+1");
        let run = agent.run(&mut conversation)?;
        facts.push((
            run.code(),
            run.turn_count(),
            run.tool_calls(),
            run.weighted(),
            tools.called(),
        ));
    }
    assert_eq!(
        facts.first(),
        facts.last(),
        "the loop behaved differently for the two sessions, so the workflow is in the loop"
    );
    Ok(())
}

#[test]
fn the_turn_loop_names_no_role_and_no_workflow() -> Fallible {
    // `src/` is the loop. If it names a role, a board or an item id, it has
    // learned about the workflow, and a session with no plan would depend on a
    // branch instead of on the caller.
    let mut offenders: Vec<String> = Vec::new();
    for file in rust_files(&crate_source())? {
        let text = without_comments(&std::fs::read_to_string(&file)?);
        for (number, line) in text.lines().enumerate() {
            for name in ["Plan", "Board", "ItemId", "WorkItem", "RoleId"] {
                // `replen-context` has a `Plan` of its own - the steps a
                // compaction takes - and a bare substring match cannot tell it
                // from a work item's plan. The board's type is `replen_plan`'s, so
                // a line whose only `Plan` is the context crate's, or a
                // `plan:` binding of that type, is not an offender.
                if name == "Plan"
                    && (line.contains("replen_base::replen_context::")
                        || line.contains("CompactionError")
                        || line.contains("plan: &Plan")
                        || line.contains("plan.summary_request"))
                {
                    continue;
                }
                if line.contains(name) {
                    offenders.push(format!(
                        "{}:{}: {}",
                        file.file_name().unwrap_or_default().to_string_lossy(),
                        number + 1,
                        line.trim()
                    ));
                }
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "the turn loop names a role or a workflow: {offenders:?}. The loop runs a conversation and \
         knows nothing about a board, an item or a plan; the session's main agent and its workflow \
         are `replen-roles`' and are handed in as a system prompt."
    );
    Ok(())
}

/// The crate's own `src/`, which the scan reads.
fn crate_source() -> PathBuf {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-agent")).join("src")
}

/// Every `.rs` file under `root`, recursively, sorted.
fn rust_files(root: &Path) -> Result<Vec<PathBuf>, Box<dyn Error>> {
    let mut found = Vec::new();
    let mut stack = vec![root.to_path_buf()];

    while let Some(directory) = stack.pop() {
        for entry in std::fs::read_dir(&directory)? {
            let entry = entry?;
            let path = entry.path();
            let kind = entry.file_type()?;
            if kind.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                found.push(path);
            }
        }
    }

    found.sort();
    Ok(found)
}

/// `text` with every comment replaced by nothing, and its newlines kept.
///
/// Without this, a doc comment that says "no `Board` here" reads as the thing it
/// explains, and the scan fails on its own explanation. Newlines survive so a
/// `//` comment cannot glue two lines into one.
fn without_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut characters = text.chars().peekable();

    while let Some(character) = characters.next() {
        if character == '/' && characters.peek() == Some(&'/') {
            for next in characters.by_ref() {
                if next == '\n' {
                    out.push('\n');
                    break;
                }
            }
        } else if character == '/' && characters.peek() == Some(&'*') {
            characters.next();
            let mut previous = '\0';
            for next in characters.by_ref() {
                if next == '\n' {
                    out.push('\n');
                }
                if previous == '*' && next == '/' {
                    break;
                }
                previous = next;
            }
        } else {
            out.push(character);
        }
    }

    out
}
