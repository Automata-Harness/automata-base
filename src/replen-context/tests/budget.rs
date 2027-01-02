//! The budget: never exceeded, and not wasted either.
//!
//! `P1.6`'s first property has two halves, and a test that asserted only the
//! first would pass for a compiler that sent four lines and called it a request.
//! So this file asserts both bounds - `used <= total` always, and `used` within
//! a line of `total` when there is more content than budget - and it asserts the
//! arithmetic in between: the report's `used` is the meter's count of the bytes
//! actually emitted, so a reader can add the sections up and get the request's
//! cost.
//!
//! The 90% lower bound is deliberately not "exactly the budget": a section is
//! cut at a line boundary, so the last line that did not fit is the only slack a
//! saturated request can have. Asserting equality would assert that the
//! compiler pads, which it does not and should not.

#[path = "support/budget.rs"]
mod support;

use replen_base::replen_context::{
    ByteMeter, Compiler, DEFAULT_TOTAL, Input, Limits, Meter, SectionKind, SectionLimit, Tokens,
};
use support::{assistant, bulky_retrieval, retrieval, session};

type Fallible = Result<(), Box<dyn std::error::Error>>;

/// A state with far more content than any budget in this file.
fn abundant() -> Input {
    session(1)
        .with_retrieval(bulky_retrieval(2_000))
        .with_artifacts(retrieval(50))
}

#[test]
fn a_request_never_exceeds_its_budget() -> Fallible {
    for total in [1_000, 4_000, 20_000, DEFAULT_TOTAL.get()] {
        let compiler = Compiler::new(Limits::with_total(Tokens::new(total)))?;
        let request = compiler.compile(&abundant())?;
        let report = request.report();
        assert!(
            report.used <= report.total,
            "used {} of {} at total {total}",
            report.used,
            report.total
        );
        assert_eq!(report.total, Tokens::new(total));
        // And the bytes agree with the number.
        assert_eq!(report.used, ByteMeter.text(&request.text()));
    }
    Ok(())
}

#[test]
fn an_abundant_state_fills_the_budget() -> Fallible {
    // The second half of the property: a compiler that respected the ceiling
    // and used a third of it would pass the test above and waste two thirds of
    // every turn's money.
    let total = Tokens::new(20_000);
    let compiler = Compiler::new(Limits::with_total(total))?;
    let request = compiler.compile(&abundant())?;
    let used = request.report().used;

    assert!(
        used.get() * 10 >= total.get() * 9,
        "used {used} of {total}, which leaves more than a tenth of the budget idle"
    );
    assert!(used <= total);
    Ok(())
}

#[test]
fn a_saturated_budget_loses_at_most_one_line() -> Fallible {
    // The 90% bound above is a policy; this one is the mechanism. A section is
    // cut at a line boundary, so the only slack a saturated request can have is
    // the line that did not fit. The retrieval body line in the fixture is
    // under 256 bytes, which is under 64 tokens under any meter this crate
    // ships with.
    let total = Tokens::new(20_000);
    let compiler = Compiler::new(Limits::with_total(total))?;
    let request = compiler.compile(&abundant())?;
    let slack = total.saturating_sub(request.report().used);
    assert!(
        slack <= Tokens::new(64),
        "left {slack} tokens unused, which is more than one line"
    );
    Ok(())
}

#[test]
fn a_small_state_does_not_invent_content() -> Fallible {
    // The other side of the same coin: the budget is a ceiling, not a target.
    // A request of one line costs one line.
    let compiler = Compiler::new(Limits::default())?;
    let request = compiler.compile(&Input::new().with_system("be brief"))?;
    assert_eq!(request.report().used, ByteMeter.text(&request.text()));
    assert!(request.report().used < Tokens::new(50));
    Ok(())
}

#[test]
fn a_newline_terminated_message_does_not_desync_the_meter() -> Fallible {
    // `Compiled::text` is the meter's view of the request: the report charges
    // each message's lines, so a message that already ends in a newline and is
    // followed by another must not be given a second separator. A plain
    // `join("\n")` would emit a blank line the report never charged for, and
    // the arithmetic would disagree with the bytes by one token per such
    // message.
    let compiler = Compiler::new(Limits::default())?;
    let input = Input::new().with_system("be brief").with_history(vec![
        replen_base::replen_provider::Message::user("first request\n"),
        assistant("first answer"),
    ]);
    let request = compiler.compile(&input)?;
    assert_eq!(request.report().used, ByteMeter.text(&request.text()));
    Ok(())
}

#[test]
fn the_report_arithmetic_is_the_bytes() -> Fallible {
    let compiler = Compiler::new(Limits::with_total(Tokens::new(12_000)))?;
    let request = compiler.compile(&abundant())?;
    let report = request.report();

    let summed: Tokens = report.sections.iter().map(|section| section.used).sum();
    assert_eq!(report.used, summed);
    assert_eq!(report.used, ByteMeter.text(&request.text()));
    Ok(())
}

#[test]
fn every_section_stays_within_its_share() -> Fallible {
    // The pool is deliberately larger than the sum of the shares, so the
    // shares bind rather than the pool. `abundant` then carries a retrieval
    // section whose need exceeds its 30k share while the pool still has room;
    // a compiler that ignored the share would spend the pool and exceed it,
    // and this loop would red. With the default 12k total the pool binds
    // first, so the share cap never gets the chance to be wrong.
    let compiler = Compiler::new(Limits::with_total(Tokens::new(200_000)))?;
    let request = compiler.compile(&abundant())?;
    let retrieval = request.report().section(SectionKind::Retrieval);
    assert!(
        retrieval.lost(),
        "the fixture's retrieval fitted inside its share, so this test proves nothing"
    );
    assert!(
        request.report().remaining() > Tokens::ZERO,
        "the pool bound before a share did, so this test proves nothing"
    );
    for section in &request.report().sections {
        assert!(
            section.used <= section.share,
            "{} used {} of a {} share",
            section.kind,
            section.used,
            section.share
        );
        assert!(
            section.used <= section.allowance,
            "{} used {} of a {} allowance",
            section.kind,
            section.used,
            section.allowance
        );
    }
    Ok(())
}

#[test]
fn a_share_caps_a_section_even_when_the_pool_has_room() -> Fallible {
    // "No section can grow without a budget" is a claim about the section, not
    // only about the request: a huge pool does not let retrieval take the lot.
    let limits = Limits::default().with_section(
        SectionKind::Retrieval,
        SectionLimit::new(500, replen_base::replen_context::OverflowPolicy::Summarize),
    );
    let compiler = Compiler::new(limits)?;
    let request = compiler.compile(&abundant())?;
    let section = request.report().section(SectionKind::Retrieval);
    assert!(section.used <= Tokens::new(500));
    assert!(
        section.lost(),
        "retrieval fitted inside 500 tokens, so this test proves nothing"
    );
    assert!(request.report().remaining() > Tokens::ZERO);
    Ok(())
}

#[test]
fn the_required_sections_are_reserved_before_the_optional_ones() -> Fallible {
    // A retrieval section large enough to eat the pool must not starve the
    // tool results: the required sections are placed first, so a request that
    // can hold them is never refused because an optional section went first.
    let mut input = abundant();
    input.tool_results = (0..20)
        .map(|index| support::tool_result(&format!("result {index}")))
        .collect();
    let compiler = Compiler::new(Limits::with_total(Tokens::new(4_000)))?;
    let request = compiler.compile(&input)?;
    let section = request.report().section(SectionKind::ToolResults);
    assert!(!section.lost(), "the tool results were cut: {section}");
    assert_eq!(
        request
            .messages()
            .iter()
            .filter(|message| message.role == replen_base::replen_provider::Role::Tool)
            .count(),
        20
    );
    Ok(())
}
