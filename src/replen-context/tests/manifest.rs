// SPDX-License-Identifier: MIT OR Apache-2.0
//! The prompt manifest: what was sent, in what size, and which module prompts
//! survived the budget.

use replen_base::replen_context::{
    Compiler, Input, Limits, ModulePrompt, OverflowPolicy, SectionKind, SectionLimit,
};

type Fallible = Result<(), Box<dyn std::error::Error>>;

fn input() -> Input {
    Input::new()
        .with_system("follow the cell rules")
        .with_module_prompts(vec![
            ModulePrompt::new("ai.a", "### ai.a\nreturn a value"),
            ModulePrompt::new("ai.b", "### ai.b\ncall the module"),
        ])
}

#[test]
fn every_fitted_module_is_named_counted_and_hashed() -> Fallible {
    let compiled = Compiler::new(Limits::default())?.compile(&input())?;
    let report = compiled.report();
    assert_eq!(report.modules.len(), 2);
    assert_eq!(report.modules[0].namespace, "ai.a");
    assert_eq!(report.modules[1].namespace, "ai.b");
    for module in &report.modules {
        assert!(module.included, "{} was dropped", module.namespace);
        assert!(!module.tokens.is_zero());
        assert_eq!(module.digest.len(), 64);
    }
    assert_ne!(report.modules[0].digest, report.modules[1].digest);
    Ok(())
}

#[test]
fn a_budget_cut_names_the_module_prompts_that_were_left_out() -> Fallible {
    let limits = Limits::default().with_section(
        SectionKind::Repl,
        SectionLimit::new(40, OverflowPolicy::Drop),
    );
    let input = Input::new()
        .with_system("instructions")
        .with_module_prompts(vec![
            ModulePrompt::new("ai.a", "### ai.a\nshort"),
            ModulePrompt::new("ai.b", format!("### ai.b\n{}", "y ".repeat(400))),
        ]);
    let compiled = Compiler::new(limits)?.compile(&input)?;
    let report = compiled.report();
    assert!(report.section(SectionKind::Repl).lost());
    let modules: Vec<(&str, bool)> = report
        .modules
        .iter()
        .map(|module| (module.namespace.as_str(), module.included))
        .collect();
    assert_eq!(modules, vec![("ai.a", true), ("ai.b", false)]);
    assert!(compiled.text().contains("ai.a"));
    assert!(!compiled.text().contains("ai.b"));
    Ok(())
}

#[test]
fn section_and_module_digests_are_stable_and_content_sensitive() -> Fallible {
    let compiler = Compiler::new(Limits::default())?;
    let first = compiler.compile(&input())?;
    let second = compiler.compile(&input())?;
    assert_eq!(
        first.report().section(SectionKind::System).digest,
        second.report().section(SectionKind::System).digest
    );
    assert_eq!(first.report().modules, second.report().modules);

    let changed = compiler.compile(
        &Input::new()
            .with_system("follow the cell rules")
            .with_module_prompts(vec![
                ModulePrompt::new("ai.a", "### ai.a\nreturn a value instead"),
                ModulePrompt::new("ai.b", "### ai.b\ncall the module"),
            ]),
    )?;
    assert_ne!(
        first.report().section(SectionKind::Repl).digest,
        changed.report().section(SectionKind::Repl).digest
    );
    assert_ne!(
        first.report().modules[0].digest,
        changed.report().modules[0].digest
    );
    assert_eq!(
        first.report().modules[1].digest,
        changed.report().modules[1].digest
    );
    Ok(())
}
