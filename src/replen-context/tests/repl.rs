//! The `repl` section: module prompts are their own stable section.
//!
//! `--- tools ---` names the tools the model may call and `--- repl ---` is
//! the hand-written documentation of the REPL modules those calls reach. The
//! two are deliberately separate, and the section sits in the stable prefix
//! after `tools` and before `skills`.

use replen_base::replen_context::{
    Compiler, Input, Limits, ModulePrompt, OverflowPolicy, SectionKind, SectionLimit,
};
use replen_base::replen_provider::ToolDefinition;

type Fallible = Result<(), Box<dyn std::error::Error>>;

#[test]
fn the_repl_section_follows_tools_and_precedes_skills() -> Fallible {
    let compiler = Compiler::new(Limits::default())?;
    let input = Input::new()
        .with_system("instructions")
        .with_tools(vec![ToolDefinition::new("repl", "run python")])
        .with_module_prompts(vec![
            ModulePrompt::new(
                "ai.fs",
                "### ai.fs\nNamespace: ai.fs\nAvailable tools: read",
            ),
            ModulePrompt::new("tools.git", "### tools.git\nNamespace: tools.git"),
        ]);
    let request = compiler.compile(&input)?;
    assert_eq!(
        request.prefix(),
        "replen-context/2\n--- system ---\ninstructions\n--- tools ---\ntool repl: run python\n--- repl ---\n### ai.fs\nNamespace: ai.fs\nAvailable tools: read\n\n### tools.git\nNamespace: tools.git"
    );
    assert!(request.report().section(SectionKind::Repl).used.get() > 0);
    assert!(request.report().section(SectionKind::Tools).used.get() > 0);
    Ok(())
}

#[test]
fn an_empty_repl_section_is_omitted() -> Fallible {
    let compiler = Compiler::new(Limits::default())?;
    let input = Input::new().with_system("instructions");
    let request = compiler.compile(&input)?;
    assert!(!request.text().contains("--- repl ---"));
    assert_eq!(
        request.report().section(SectionKind::Repl).outcome,
        replen_base::replen_context::Outcome::Empty
    );
    Ok(())
}

#[test]
fn a_module_prompt_is_dropped_whole_when_it_does_not_fit() -> Fallible {
    let limits = Limits::default().with_section(
        SectionKind::Repl,
        SectionLimit::new(40, OverflowPolicy::Drop),
    );
    let compiler = Compiler::new(limits)?;
    let input = Input::new()
        .with_system("instructions")
        .with_module_prompts(vec![
            ModulePrompt::new("ai.a", format!("### ai.a\n{}", "x ".repeat(10))),
            ModulePrompt::new("ai.b", format!("### ai.b\n{}", "y ".repeat(400))),
        ]);
    let request = compiler.compile(&input)?;
    let text = request.text();
    assert!(text.contains("### ai.a"), "{text}");
    assert!(!text.contains("### ai.b"), "{text}");
    assert!(request.report().section(SectionKind::Repl).lost());
    Ok(())
}
