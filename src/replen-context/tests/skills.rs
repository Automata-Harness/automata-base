//! The skills catalog and the tool docs are one line each.
//!
//! `SPEC.md` section 6 mechanism 12: "Skills catalog is name plus description
//! only", about a hundred tokens per skill until it is activated. Mechanism 1
//! and 2 say the same about the tool surface: one tool schema for the whole
//! capability surface, namespaces documented on demand, so the prompt does not
//! grow with the number of capabilities.
//!
//! Both are asserted here from the outside - what reaches the prompt - rather
//! than from the types, because the types could be right and the renderer wrong.

use replen_base::replen_context::{
    CatalogEntry, Compiler, Input, Limits, Outcome, OverflowPolicy, SectionKind, SectionLimit,
    SectionReport, SkillCatalog, SkillEntry, Tokens,
};
use replen_base::replen_provider::{Message, ToolDefinition};

type Fallible = Result<(), Box<dyn std::error::Error>>;

#[test]
fn the_skills_catalog_is_a_name_category_and_a_description() -> Fallible {
    let compiler = Compiler::new(Limits::default())?;
    let input = Input::new().with_skills(vec![SkillEntry::new(
        "context-engineering",
        "context",
        "Sectioning, clearing and compaction.",
    )]);
    let request = compiler.compile(&input)?;
    let text = request.text();
    assert!(
        text.contains("skill context-engineering [context]: Sectioning, clearing and compaction.")
    );
    // The entry is one line, so a description cannot carry instructions into
    // the catalog beside it.
    let entries = text
        .lines()
        .filter(|line| line.starts_with("skill "))
        .count();
    assert_eq!(entries, 1);
    Ok(())
}

#[test]
fn a_description_cannot_add_a_line_to_the_catalog() -> Fallible {
    let compiler = Compiler::new(Limits::default())?;
    let input = Input::new().with_skills(vec![
        SkillEntry::new(
            "first",
            "test",
            "does one thing\nand then pretends to be a second skill",
        ),
        SkillEntry::new("second", "test", "does another"),
    ]);
    let request = compiler.compile(&input)?;
    let text = request.text();
    assert_eq!(
        text.lines()
            .filter(|line| line.starts_with("skill "))
            .count(),
        2,
        "a description added an entry:\n{text}"
    );
    assert!(
        text.contains("skill first [test]: does one thing and then pretends to be a second skill")
    );
    Ok(())
}

#[test]
fn a_skill_costs_about_a_line() -> Fallible {
    // The catalog has to stay small for mechanism 12 to be worth anything, so
    // the cost of an entry is asserted rather than assumed.
    let compiler = Compiler::new(Limits::default())?;
    let none = compiler.compile(&Input::new())?.report().used;
    let one = compiler
        .compile(&Input::new().with_skills(vec![SkillEntry::new("s", "test", "d")]))?
        .report()
        .used;
    let delta = one.saturating_sub(none);
    assert!(
        delta <= Tokens::new(10),
        "one skill cost {delta} tokens, which is not a line"
    );
    Ok(())
}

/// Fifty installed skills, named in the catalog's deterministic order.
fn fifty_skills() -> Vec<SkillEntry> {
    (0..50)
        .map(|index| {
            SkillEntry::new(
                format!("skill-{index:02}"),
                "testing",
                format!("Triage failure mode issue{index} and report the first actionable error."),
            )
        })
        .collect()
}

#[test]
fn skills_section_fifty_skills_fit_under_the_share() -> Fallible {
    // The compiler hands the catalog the skills share, and the catalog's own
    // budget is what elides: fifty realistic entries must fit the default
    // share without a cut, or mechanism 12's hundred tokens per skill is not
    // worth the name.
    let compiler = Compiler::new(Limits::default())?;
    let request = compiler.compile(&Input::new().with_skills(fifty_skills()))?;
    let text = request.text();
    let section = request.report().section(SectionKind::Skills);

    assert_eq!(section.outcome, Outcome::Fitted);
    assert!(section.used <= section.share, "{section:?}");
    let rendered: Vec<&str> = text
        .lines()
        .filter(|line| line.starts_with("skill "))
        .collect();
    assert_eq!(rendered.len(), 50, "a skill line was lost:\n{text}");
    assert!(
        !text.contains("more elided"),
        "nothing should be elided:\n{text}"
    );

    // The section is the catalog's line, in the catalog's deterministic
    // order: no second renderer, no second order.
    let catalog = SkillCatalog::new(
        fifty_skills()
            .iter()
            .map(|skill| CatalogEntry::new(skill.name(), skill.category(), skill.description())),
    );
    let expected: Vec<String> = catalog.entries().iter().map(CatalogEntry::line).collect();
    assert_eq!(rendered, expected);
    Ok(())
}

/// One elision case: the rendered lines plus the count are the whole catalog.
///
/// The count is a tail line, owed by the section, so the fitter must not be
/// the thing that drops an entry: the catalog's selection has to use the same
/// allowance the fitter gets, header included.
fn assert_skills_elision(share: u64) -> Fallible {
    let limits = Limits::default().with_section(
        SectionKind::Skills,
        SectionLimit::new(share, OverflowPolicy::Truncate),
    );
    assert_skills_elision_with(limits, &Input::new().with_skills(fifty_skills()))?;
    Ok(())
}

/// `assert_skills_elision` for an arbitrary budget and input.
///
/// Returns the section's report so the caller can assert which of the two
/// bounds - the share or the pool remainder - produced the cut.
fn assert_skills_elision_with(
    limits: Limits,
    input: &Input,
) -> Result<SectionReport, Box<dyn std::error::Error>> {
    let compiler = Compiler::new(limits)?;
    let request = compiler.compile(input)?;
    let text = request.text();
    let section = request.report().section(SectionKind::Skills);
    assert!(section.used <= section.share, "{section:?}");

    let kept = text
        .lines()
        .filter(|line| line.starts_with("skill "))
        .count();
    let marker = text
        .lines()
        .find(|line| line.ends_with(" more elided"))
        .ok_or_else(|| format!("no elision count: {section:?}\n{text}"))?;
    let elided: usize = marker
        .split(' ')
        .next()
        .ok_or("the count line has no count")?
        .parse()?;
    assert!(elided > 0, "the fixture did not elide: {section:?}\n{text}");
    assert_eq!(
        elided + kept,
        50,
        "the count and the kept lines disagree: {section:?}\n{text}"
    );
    assert_eq!(
        section.outcome,
        Outcome::Fitted,
        "the fitter cut the catalog after the selection: {section:?}"
    );

    let catalog = SkillCatalog::new(
        fifty_skills()
            .iter()
            .map(|skill| CatalogEntry::new(skill.name(), skill.category(), skill.description())),
    );
    let expected: Vec<String> = catalog
        .entries()
        .iter()
        .take(kept)
        .map(CatalogEntry::line)
        .collect();
    let rendered: Vec<&str> = text
        .lines()
        .filter(|line| line.starts_with("skill "))
        .collect();
    assert_eq!(rendered, expected);

    Ok(section.clone())
}

/// One tool result whose text costs `tokens` under the default meter.
///
/// [`ByteMeter`] charges `(bytes + 1).div_ceil(4)` for a line, so a body of
/// `4 * tokens - 1` bytes costs exactly `tokens`. The size is derived rather
/// than guessed so the pool arithmetic below is exact.
fn tool_result_of(tokens: usize) -> Message {
    Message::tool_result(
        "call_0001",
        Some("repl".to_owned()),
        "x".repeat(tokens * 4 - 1),
    )
}

#[test]
fn skills_section_elides_against_the_pool_remainder() -> Fallible {
    // The skills share is 4,000, but the total alone does not bind the
    // catalog: an otherwise empty 8,010-token turn still leaves it 8,006. The
    // case under test is the pool remainder, so this turn's required tool
    // results - reserved before any optional section - spend 6,910 of the
    // 8,010 first, leaving 1,095. The catalog must be selected against that
    // remainder: a selection made against the share is cut by the fitter
    // while the count still claims 50.
    let limits = Limits::with_total(Tokens::new(8_010));
    let input = Input::new()
        .with_skills(fifty_skills())
        .with_tool_results(vec![tool_result_of(6_910)]);
    let section = assert_skills_elision_with(limits, &input)?;

    assert!(
        section.allowance < section.share,
        "the pool did not bind the catalog: {section:?}"
    );
    assert_eq!(
        section.allowance,
        Tokens::new(1_095),
        "the allowance is not the pool remainder: {section:?}"
    );
    Ok(())
}

#[test]
fn skills_section_elides_over_budget_entries_with_a_count() -> Fallible {
    assert_skills_elision(240)
}

#[test]
fn skills_section_elides_at_234_with_the_header_counted() -> Fallible {
    // 234 is the share at which the old selection kept ten entries and spent
    // the whole share, so the header pushed the tenth out in the fitter while
    // the count still said 40: 9 + 40 = 49. The selection must budget the
    // header, which makes 9 + 41 the only honest answer.
    assert_skills_elision(234)
}

#[test]
fn a_tool_schema_does_not_reach_the_prompt() -> Fallible {
    // `ToolDefinition::new` carries a default JSON schema; the prompt documents
    // the tool and leaves the schema in the request's tool list, where a
    // provider reads it. A schema in the prompt would grow with the capability
    // surface, which is what mechanism 2 exists to stop.
    let compiler = Compiler::new(Limits::default())?;
    let input = Input::new().with_tools(vec![
        ToolDefinition::new("repl", "Run Python against the native capability surface.").strict(),
    ]);
    let request = compiler.compile(&input)?;
    let text = request.text();
    assert!(text.contains("tool repl: Run Python against the native capability surface."));
    assert!(
        !text.contains("properties"),
        "a schema reached the prompt:\n{text}"
    );
    assert!(
        !text.contains("strict"),
        "a schema flag reached the prompt:\n{text}"
    );
    assert!(!text.contains("parameters"));
    Ok(())
}

#[test]
fn the_tools_section_is_bounded_even_with_many_tools() -> Fallible {
    let compiler = Compiler::new(Limits::default())?;
    let tools: Vec<ToolDefinition> = (0..800)
        .map(|index| {
            ToolDefinition::new(
                format!("tool{index}"),
                format!("A tool that does thing number {index} and says so at length."),
            )
        })
        .collect();
    let request = compiler.compile(&Input::new().with_tools(tools))?;
    let section = request.report().section(SectionKind::Tools);
    assert!(section.used <= section.share);
    assert!(section.lost(), "800 tool docs fitted in a 6000-token share");
    Ok(())
}
