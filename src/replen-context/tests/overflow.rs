//! Overflow: a section that does not fit is reported, and the report says which
//! section, which policy was configured and which policy ran.
//!
//! `P1.6`'s third property, and its evidence line: "an overflow names the
//! section and the policy applied". The precedent is `replen-index`'s `PassReport`,
//! where a file the extractor refused is named rather than skipped, and the
//! reason is the same: a loss nobody can see is a loss nobody can fix.
//!
//! The three policies are exercised here as the three answers a budget can give:
//! keep the front, keep the labels, keep whole entries. Each one is asserted on
//! both sides - what reached the prompt and what the report says about what did
//! not - because a policy that silently did something else would pass a test
//! that only read one side.

#[path = "support/overflow.rs"]
mod support;

use replen_base::replen_context::{
    Bound, Compiler, ContextError, Input, Limits, Outcome, OverflowPolicy, SectionKind,
    SectionLimit, Tokens,
};
use support::{bulky_retrieval, retrieval, session, tool_result};

type Fallible = Result<(), Box<dyn std::error::Error>>;

/// What `kind` costs when it fits whole, divided by two.
///
/// Derived rather than guessed: a share written as a literal would encode how
/// long the fence banner happens to be today, and would stop cutting the day
/// somebody shortened it.
fn half_of(input: &Input, kind: SectionKind) -> Result<Tokens, Box<dyn std::error::Error>> {
    let whole = Compiler::new(Limits::default())?
        .compile(input)?
        .report()
        .section(kind)
        .used;
    assert!(whole > Tokens::new(2), "{kind} is too small to halve");
    Ok(Tokens::new(whole.get() / 2))
}

#[test]
fn overflow_names_the_section_and_the_policy() -> Fallible {
    // The share is derived from what the section costs whole, so the test does
    // not depend on how long the banner happens to be: half of a section is
    // always a cut.
    let input = session(1).with_retrieval(bulky_retrieval(6));
    let share = half_of(&input, SectionKind::Retrieval)?;
    let limits = Limits::default().with_section(
        SectionKind::Retrieval,
        SectionLimit::new(share.get(), OverflowPolicy::Summarize),
    );
    let compiler = Compiler::new(limits)?;
    let request = compiler.compile(&input)?;

    let report = request.report();
    assert!(!report.fits());
    let section = report.section(SectionKind::Retrieval);
    assert!(section.lost());

    let line = report.to_string();
    assert!(
        line.contains("retrieval"),
        "the report does not name it: {line}"
    );
    assert!(
        line.contains("summarize"),
        "the report does not name the policy: {line}"
    );
    assert!(
        line.contains("applied summarize"),
        "the report does not name what ran: {line}"
    );
    assert!(
        line.contains(&format!("share {share}")),
        "the report does not name the bound: {line}"
    );
    Ok(())
}

#[test]
fn summarizing_keeps_whole_blocks_then_an_index_of_the_rest() -> Fallible {
    let blocks = bulky_retrieval(6);
    let input = session(1).with_retrieval(blocks.clone());
    let share = half_of(&input, SectionKind::Retrieval)?;
    let limits = Limits::default().with_section(
        SectionKind::Retrieval,
        SectionLimit::new(share.get(), OverflowPolicy::Summarize),
    );
    let compiler = Compiler::new(limits)?;
    let request = compiler.compile(&input)?;
    let text = request.text();

    // Every label that is represented is one of the front blocks, in order: a
    // summary of a ranked list is an index of its best items, never of a
    // scattered subset.
    let present = blocks
        .iter()
        .take_while(|block| text.contains(&format!("[{}]", block.label())))
        .count();
    assert!(present > 0, "no label survived");
    for block in blocks.iter().skip(present) {
        assert!(
            !text.contains(&format!("[{}]", block.label())),
            "{} is a gap in the index",
            block.label()
        );
    }

    // And the front kept its bodies. Summarising the whole section would have
    // spent a fraction of the allowance and handed the model an index where it
    // could have had the code, which is the waste the budget exists to prevent.
    let with_body = blocks
        .iter()
        .take(present)
        .filter(|block| text.contains(block.body()))
        .count();
    assert!(
        with_body > 0 && with_body < present,
        "{with_body} of {present} represented blocks kept their bodies"
    );

    match request.report().section(SectionKind::Retrieval).outcome {
        Outcome::Summarized {
            blocks: reduced,
            kept,
            dropped,
        } => {
            assert_eq!(kept, present);
            assert_eq!(reduced, present - with_body);
            assert_eq!(dropped, blocks.len() - present);
        }
        other => panic!("expected a summary, got {other}"),
    }
    Ok(())
}

#[test]
fn truncation_keeps_the_front_and_counts_what_it_lost() -> Fallible {
    let blocks = bulky_retrieval(6);
    let input = session(1).with_retrieval(blocks.clone());
    let share = half_of(&input, SectionKind::Retrieval)?;
    let limits = Limits::default().with_section(
        SectionKind::Retrieval,
        SectionLimit::new(share.get(), OverflowPolicy::Truncate),
    );
    let compiler = Compiler::new(limits)?;
    let request = compiler.compile(&input)?;

    let text = request.text();
    assert!(text.contains(&format!("[{}]", blocks[0].label())));
    assert!(!text.contains(&format!("[{}]", blocks[5].label())));

    match request.report().section(SectionKind::Retrieval).outcome {
        Outcome::Cut {
            kept,
            dropped,
            lines_withheld,
        } => {
            assert_eq!(kept + dropped, 6);
            assert!(kept > 0 && dropped > 0, "kept {kept}, dropped {dropped}");
            assert!(lines_withheld > 0);
        }
        other => panic!("expected a cut, got {other}"),
    }
    Ok(())
}

#[test]
fn dropping_keeps_whole_blocks_and_never_half_an_artifact() -> Fallible {
    let blocks = bulky_retrieval(6);
    let input = session(1).with_artifacts(blocks.clone());
    let share = half_of(&input, SectionKind::Artifacts)?;
    let limits = Limits::default().with_section(
        SectionKind::Artifacts,
        SectionLimit::new(share.get(), OverflowPolicy::Drop),
    );
    let compiler = Compiler::new(limits)?;
    let request = compiler.compile(&input)?;

    let text = request.text();
    // Whatever fitted, fitted whole: a label never appears without its body.
    let mut kept = 0;
    for block in &blocks {
        let label = format!("[{}]", block.label());
        if text.contains(&label) {
            kept += 1;
            assert!(
                text.contains(block.body()),
                "{} was kept without its body",
                block.label()
            );
        }
    }
    assert!(kept > 0 && kept < 6, "kept {kept} of 6");
    let expected: usize = blocks
        .iter()
        .filter(|block| !text.contains(&format!("[{}]", block.label())))
        .map(|block| 1 + block.body().lines().count())
        .sum();
    match request.report().section(SectionKind::Artifacts).outcome {
        Outcome::Cut {
            kept: reported,
            dropped,
            lines_withheld,
        } => {
            assert_eq!(reported, kept);
            assert_eq!(reported + dropped, 6);
            // A drop removes whole blocks, so what it withheld is exactly the
            // lines of the blocks it did not keep.
            assert_eq!(lines_withheld, expected, "a drop cut inside a block");
        }
        other => panic!("expected a cut, got {other}"),
    }
    Ok(())
}

#[test]
fn a_required_section_that_does_not_fit_the_pool_is_refused() -> Fallible {
    let compiler = Compiler::new(Limits::with_total(Tokens::new(200)))?;
    let mut input = session(1);
    input.tool_results = (0..40)
        .map(|index| tool_result(&format!("a long enough tool result, number {index}")))
        .collect();

    let error = match compiler.compile(&input) {
        Ok(request) => panic!(
            "compiled a request with {} of 200 tokens",
            request.report().used
        ),
        Err(error) => error,
    };
    match &error {
        ContextError::DoesNotFit { kind, .. } => assert_eq!(*kind, SectionKind::ToolResults),
        other => panic!("expected a refusal, got {other}"),
    }
    assert_eq!(error.bound(), Some(Bound::Pool));
    assert_eq!(error.code(), "context.does_not_fit");
    // The message names the section and the numbers, not just the fact.
    let message = error.to_string();
    assert!(message.contains("tool results"), "{message}");
    assert!(message.contains("200"), "{message}");
    Ok(())
}

#[test]
fn a_required_section_over_its_own_share_is_refused() -> Fallible {
    // A huge pool does not help: the share is the promise that the section
    // stays bounded, and a required section that cannot be bounded is a
    // configuration error rather than a cut.
    let limits = Limits::default().with_section(
        SectionKind::System,
        SectionLimit::new(10, OverflowPolicy::Truncate).required(),
    );
    let compiler = Compiler::new(limits)?;
    let Err(error) = compiler.compile(&session(1)) else {
        panic!("a ten-token share held the system prompt");
    };
    assert_eq!(error.bound(), Some(Bound::Share));
    match error {
        ContextError::DoesNotFit { kind, .. } => assert_eq!(kind, SectionKind::System),
        other => panic!("expected a refusal, got {other}"),
    }
    Ok(())
}

#[test]
fn an_optional_section_with_no_room_is_dropped_not_refused() -> Fallible {
    // The pool is exhausted by the required sections, so an optional one gets
    // nothing - and that is an outcome, not an error.
    let mut input = Input::new().with_system("instructions");
    input.tool_results = (0..30)
        .map(|index| tool_result(&format!("result {index}")))
        .collect();
    input.retrieval = retrieval(20);
    let compiler = Compiler::new(Limits::with_total(Tokens::new(120)))?;
    let request = compiler.compile(&input)?;
    let section = request.report().section(SectionKind::Retrieval);
    assert_eq!(section.used, Tokens::ZERO);
    assert!(matches!(
        section.outcome,
        Outcome::Dropped(replen_base::replen_context::DropReason::NoRoom)
    ));
    assert!(!request.text().contains("<<<DATA"));
    Ok(())
}

#[test]
fn a_cut_data_section_still_closes_its_fence() -> Fallible {
    // The fence is what keeps data from reading as instructions, so a cut
    // section that lost its closing marker would be a worse failure than the
    // cut itself.
    let limits = Limits::default().with_section(
        SectionKind::Retrieval,
        SectionLimit::new(90, OverflowPolicy::Truncate),
    );
    let compiler = Compiler::new(limits)?;
    let request = compiler.compile(&session(1).with_retrieval(retrieval(10)))?;
    let text = request.text();
    assert!(text.contains("<<<DATA"));
    assert_eq!(
        text.lines().filter(|line| *line == "DATA>>>").count(),
        1,
        "the fence did not close exactly once:\n{text}"
    );
    Ok(())
}

#[test]
fn a_dropped_section_costs_nothing() -> Fallible {
    let limits = Limits::default().with_section(
        SectionKind::Retrieval,
        SectionLimit::new(1, OverflowPolicy::Truncate),
    );
    let compiler = Compiler::new(limits)?;
    let request = compiler.compile(&session(1).with_retrieval(retrieval(4)))?;
    let section = request.report().section(SectionKind::Retrieval);
    assert_eq!(section.used, Tokens::ZERO);
    assert_eq!(section.allowance, Tokens::new(1));
    Ok(())
}

#[test]
fn the_transcript_is_cut_from_the_oldest_end() -> Fallible {
    // A long session loses its oldest exchanges, never its newest: the turn the
    // model is about to answer is the one that has to be there.
    let mut input = session(40);
    input.tool_results.clear();
    input.retrieval.clear();
    let share = half_of(&input, SectionKind::History)?;
    let limits = Limits::default().with_section(
        SectionKind::History,
        SectionLimit::new(share.get(), OverflowPolicy::Truncate),
    );
    let compiler = Compiler::new(limits)?;
    let request = compiler.compile(&input)?;

    let history: Vec<&replen_base::replen_provider::Message> = request
        .messages()
        .iter()
        .filter(|message| message.role != replen_base::replen_provider::Role::System)
        .collect();
    assert_ne!(history, [] as [&replen_base::replen_provider::Message; 0]);
    assert_eq!(
        history.last().map(|message| message.content.text()),
        input.history.last().map(|message| message.content.text())
    );
    assert!(
        history.len() < input.history.len(),
        "the transcript fitted, so this test proves nothing"
    );
    // The oldest exchange is the one that went.
    assert!(!request.text().contains("request 0"));

    let section = request.report().section(SectionKind::History);
    assert!(section.lost());
    assert_eq!(section.applied, Some(OverflowPolicy::Truncate));
    match section.outcome {
        Outcome::Cut {
            kept,
            dropped,
            lines_withheld,
        } => {
            assert_eq!(kept, history.len());
            assert_eq!(kept + dropped, input.history.len());
            assert_eq!(lines_withheld, dropped);
        }
        other => panic!("expected a cut, got {other}"),
    }
    Ok(())
}

#[test]
fn an_empty_section_costs_nothing_and_says_so() -> Fallible {
    // A section that is present but empty is `Empty`, not `Cut`: nothing was
    // lost, there was nothing to lose, and a caller reading the report must be
    // able to tell those apart.
    let compiler = Compiler::new(Limits::default())?;
    let request = compiler.compile(&session(1))?;
    let artifacts = request.report().section(SectionKind::Artifacts);
    assert_eq!(artifacts.outcome, Outcome::Empty);
    assert_eq!(artifacts.used, Tokens::ZERO);
    assert!(!artifacts.lost());
    Ok(())
}
