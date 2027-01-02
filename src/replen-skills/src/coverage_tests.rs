//! The matrix, held to its own claims: four classes, one status each.
//!
//! The fixture is the one the item asks for: a trace set with a covered class,
//! a stale one, a missing one and an orphaned skill, all derived from files
//! under the test's own temporary root. Every status is asserted, not just the
//! aggregate, because an aggregate that is right for the wrong four classes is
//! the failure a status table exists to prevent.

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};

use crate::replen_testkit::TempDir;

use super::{
    ClassRow, ClassRule, ClassRules, Coverage, CoverageError, Evidence, MIN_SESSIONS, SkillVerdict,
    Status, TRACES_FORMAT, Trace, Traces, VerdictReason,
};
use crate::replen_skills::catalog::{Catalog, Layers};
use crate::replen_skills::trust::{CleanRoom, TrustMaterial};

type TestResult = Result<(), Box<dyn Error>>;

/// A `SKILL.toml` body; `module` adds the `[python]` table the parser expects.
fn manifest(name: &str, description: &str, triggers: &[&str], module: Option<&str>) -> String {
    let triggers = triggers
        .iter()
        .map(|trigger| format!("\"{trigger}\""))
        .collect::<Vec<_>>()
        .join(", ");
    let python = module.map_or_else(String::new, |module| {
        format!("[python]\nmodule = \"{module}\"\npure = true\n")
    });
    format!(
        "[skill]\n\
         name = \"{name}\"\n\
         version = \"0.1.0\"\n\
         description = \"{description}\"\n\
         category = \"test\"\n\
         visibility = \"internal\"\n\
         activation = \"auto\"\n\
         triggers = [{triggers}]\n\
         instructions = \"\"\"\n\
         Do the thing this declaration names.\n\
         \"\"\"\n\
         {python}"
    )
}

/// Write one skill directory, and the module file when it ships Python.
fn write_skill(
    root: &Path,
    name: &str,
    description: &str,
    triggers: &[&str],
    module: Option<&str>,
) -> Result<PathBuf, Box<dyn Error>> {
    let directory = root.join(name);
    fs::create_dir_all(&directory)?;
    fs::write(
        directory.join("SKILL.toml"),
        manifest(name, description, triggers, module),
    )?;
    if let Some(module) = module {
        fs::write(directory.join(format!("{module}.py")), "VALUE = 1\n")?;
    }
    Ok(directory)
}

/// The rules the fixture's traces are classified with.
fn rules() -> ClassRules {
    ClassRules::new(vec![
        ClassRule::new("alpha").with_paths(["area/alpha/"]),
        ClassRule::new("beta").with_paths(["area/beta/"]),
        ClassRule::new("delta").with_paths(["area/delta/"]),
        ClassRule::new("epsilon").with_paths(["area/epsilon/"]),
        ClassRule::new("zeta").with_paths(["area/zeta/"]),
    ])
}

/// The four-class fixture: covered, stale, missing, and an orphaned skill.
struct Fixture {
    directory: TempDir,
    skills: PathBuf,
    catalog: Catalog,
}

impl Fixture {
    fn new() -> Result<Self, Box<dyn Error>> {
        let directory = TempDir::new("coverage")?;
        let skills = directory.path().join("skills");
        fs::create_dir_all(&skills)?;
        write_skill(
            &skills,
            "covered-skill",
            "Do the alpha task.",
            &["alpha task"],
            None,
        )?;
        write_skill(
            &skills,
            "stale-skill",
            "Do the gamma task.",
            &["gamma task"],
            None,
        )?;
        write_skill(
            &skills,
            "python-skill",
            "Do the epsilon task in code.",
            &["epsilon task"],
            Some("module"),
        )?;
        write_skill(
            &skills,
            "orphan-skill",
            "Do the zeta task.",
            &["zeta task"],
            None,
        )?;
        let catalog = load(&skills)?;
        Ok(Self {
            directory,
            skills,
            catalog,
        })
    }

    fn root(&self) -> &Path {
        self.directory.path()
    }

    fn skills(&self) -> &Path {
        &self.skills
    }

    fn catalog(&self) -> &Catalog {
        &self.catalog
    }

    fn reload(&self) -> Result<Catalog, Box<dyn Error>> {
        load(&self.skills)
    }

    fn evidence(&self) -> Result<Vec<Evidence>, Box<dyn Error>> {
        Ok(Evidence::read(self.root(), &self.catalog)?)
    }

    fn compile(&self, traces: &Traces) -> Result<Coverage, Box<dyn Error>> {
        self.compile_with(&self.catalog, traces)
    }

    fn compile_with(&self, catalog: &Catalog, traces: &Traces) -> Result<Coverage, Box<dyn Error>> {
        Ok(Coverage::compile(
            catalog,
            traces,
            &rules(),
            &self.evidence()?,
        ))
    }
}

/// The catalog of one fixture root, with no global layer.
fn load(skills: &Path) -> Result<Catalog, Box<dyn Error>> {
    let catalog = Catalog::load(&Layers::new().with_workspace(skills))?;
    assert!(
        catalog.rejected().is_empty(),
        "the fixture catalog refused a declaration: {:?}",
        catalog.rejected()
    );
    Ok(catalog)
}

/// The four classes: two sessions each, so every one of them is judged.
fn fixture_traces() -> Traces {
    let mut traces = Traces::new();
    for (id, path, task, skill) in [
        (
            "a1",
            "area/alpha/one.rs",
            "the alpha task",
            Some("covered-skill"),
        ),
        (
            "a2",
            "area/alpha/two.rs",
            "another alpha task",
            Some("covered-skill"),
        ),
        (
            "b1",
            "area/beta/one.rs",
            "the beta job",
            Some("stale-skill"),
        ),
        (
            "b2",
            "area/beta/two.rs",
            "another beta job",
            Some("stale-skill"),
        ),
        ("d1", "area/delta/one.rs", "the delta job", None),
        ("d2", "area/delta/two.rs", "another delta job", None),
        (
            "e1",
            "area/epsilon/one.rs",
            "the epsilon task",
            Some("python-skill"),
        ),
        (
            "e2",
            "area/epsilon/two.rs",
            "another epsilon task",
            Some("python-skill"),
        ),
    ] {
        let mut trace = Trace::new(id, task).with_paths([path]);
        if let Some(skill) = skill {
            trace = trace.with_skills([skill]);
        }
        traces.push(trace);
    }
    traces
}

/// One class row by name.
fn class<'a>(coverage: &'a Coverage, name: &str) -> &'a ClassRow {
    coverage
        .classes()
        .iter()
        .find(|row| row.class() == name)
        .unwrap_or_else(|| panic!("`{name}` is not a class"))
}

#[test]
fn the_four_class_fixture_gets_one_status_each() -> TestResult {
    let fixture = Fixture::new()?;
    let coverage = fixture.compile(&fixture_traces())?;

    let alpha = class(&coverage, "alpha");
    assert_eq!(alpha.status(), Status::Covered, "{alpha:?}");
    assert_eq!(alpha.reason(), VerdictReason::Proven);
    assert_eq!(alpha.sessions(), 2);
    assert_eq!(alpha.skills().len(), 1);

    let beta = class(&coverage, "beta");
    assert_eq!(beta.status(), Status::Stale, "{beta:?}");
    assert_eq!(beta.reason(), VerdictReason::TriggerDrifted);

    let delta = class(&coverage, "delta");
    assert_eq!(delta.status(), Status::Missing, "{delta:?}");
    assert_eq!(delta.reason(), VerdictReason::NoSkill);
    assert_eq!(delta.skills(), Vec::<SkillVerdict>::new());

    assert_eq!(
        coverage
            .orphans()
            .iter()
            .map(|orphan| (orphan.skill(), orphan.status()))
            .collect::<Vec<_>>(),
        vec![("orphan-skill", Status::Orphaned)],
        "a skill no class names is orphaned, and only that one"
    );

    // Two of eight sessions are covered; the rest are a gap.
    let target = coverage.target();
    assert_eq!(target.covered, 2);
    assert_eq!(target.total, 8);
    assert_eq!(target.percent(), "25.0%");

    Ok(())
}

#[test]
fn the_gaps_are_ranked_by_session_count() -> TestResult {
    let fixture = Fixture::new()?;
    let mut traces = fixture_traces();
    // Give `delta` the largest gap, and leave `beta` and `epsilon` behind it.
    for id in ["d3", "d4"] {
        traces.push(Trace::new(id, "more delta job").with_paths(["area/delta/three.rs"]));
    }
    let coverage = fixture.compile(&traces)?;
    let gaps = coverage.gaps();
    assert_eq!(
        gaps.iter().map(|row| row.class()).collect::<Vec<_>>(),
        vec!["delta", "beta", "epsilon"],
        "the ranking is the session count, not the status"
    );
    assert_eq!(gaps[0].sessions(), 4);
    Ok(())
}

#[test]
fn a_drifted_trigger_reds_the_covered_class() -> TestResult {
    let fixture = Fixture::new()?;
    let traces = fixture_traces();
    let before = fixture.compile(&traces)?;
    assert_eq!(class(&before, "alpha").status(), Status::Covered);

    // The drift: the declaration is reworded, so no recorded session reaches
    // the skill any more. No clean-room pass recorded a digest, so the
    // material half cannot be what reds it.
    write_skill(
        fixture.skills(),
        "covered-skill",
        "Do the omega task.",
        &["omega task"],
        None,
    )?;
    let catalog = fixture.reload()?;
    let after = fixture.compile_with(&catalog, &traces)?;
    let alpha = class(&after, "alpha");
    assert_eq!(alpha.status(), Status::Stale, "{alpha:?}");
    assert_eq!(alpha.reason(), VerdictReason::TriggerDrifted);
    assert_ne!(
        before.to_markdown(),
        after.to_markdown(),
        "a drifted trigger must change the report, or the gate cannot see it"
    );
    assert_ne!(
        before.table_hash(),
        after.table_hash(),
        "the class table hash is the comparable record of the run"
    );
    Ok(())
}

#[test]
fn a_skill_that_reaches_one_class_does_not_cover_another() -> TestResult {
    // Two classes name one skill, and the skill's trigger matches only the
    // first class's prose. The reach set is the class's own sessions, so the
    // second class is `stale`; a reach set computed over the whole trace set
    // would let the first class's session cover the second, which is the
    // defect this fixture exists to catch.
    let directory = TempDir::new("coverage-shared")?;
    let skills = directory.path().join("skills");
    fs::create_dir_all(&skills)?;
    write_skill(
        &skills,
        "shared-skill",
        "Do the alpha task.",
        &["alpha task"],
        None,
    )?;
    let catalog = load(&skills)?;
    let rules = ClassRules::new(vec![
        ClassRule::new("alpha").with_paths(["area/alpha/"]),
        ClassRule::new("beta").with_paths(["area/beta/"]),
    ]);
    let mut traces = Traces::new();
    for (id, path, task) in [
        ("a1", "area/alpha/one.rs", "the alpha task"),
        ("a2", "area/alpha/two.rs", "another alpha task"),
        ("b1", "area/beta/one.rs", "the beta job"),
        ("b2", "area/beta/two.rs", "another beta job"),
    ] {
        traces.push(
            Trace::new(id, task)
                .with_paths([path])
                .with_skills(["shared-skill"]),
        );
    }
    let evidence = Evidence::read(directory.path(), &catalog)?;
    let coverage = Coverage::compile(&catalog, &traces, &rules, &evidence);

    let alpha = class(&coverage, "alpha");
    assert_eq!(alpha.status(), Status::Covered, "{alpha:?}");
    assert_eq!(alpha.reason(), VerdictReason::Proven);

    let beta = class(&coverage, "beta");
    assert_eq!(
        beta.status(),
        Status::Stale,
        "`shared-skill` reaches `alpha` and must not cover `beta`: {beta:?}"
    );
    assert_eq!(beta.reason(), VerdictReason::TriggerDrifted);
    assert!(
        coverage
            .to_markdown()
            .contains("| beta | shared-skill | `stale` |"),
        "the report must name the class and the skill that drifted"
    );
    assert_eq!(
        coverage.target().covered,
        2,
        "only the class the trigger reaches counts as covered"
    );
    Ok(())
}

#[test]
fn too_few_sessions_is_unknown_and_never_a_guess() -> TestResult {
    let fixture = Fixture::new()?;
    let mut traces = Traces::new();
    traces.push(
        Trace::new("z1", "the zeta task")
            .with_paths(["area/zeta/one.rs"])
            .with_skills(["orphan-skill"]),
    );
    assert!(traces.len() < usize::try_from(MIN_SESSIONS)?);
    let coverage = fixture.compile(&traces)?;
    let zeta = class(&coverage, "zeta");
    assert_eq!(zeta.status(), Status::Unknown, "{zeta:?}");
    assert_eq!(zeta.reason(), VerdictReason::TooFewSessions);
    assert!(
        zeta.skills().is_empty(),
        "an unjudged class has no verdicts"
    );
    Ok(())
}

#[test]
fn a_skill_that_ships_code_needs_a_clean_room_pass() -> TestResult {
    let fixture = Fixture::new()?;
    let traces = fixture_traces();
    let without = fixture.compile(&traces)?;
    let epsilon = class(&without, "epsilon");
    assert_eq!(epsilon.status(), Status::Unknown, "{epsilon:?}");
    assert_eq!(epsilon.reason(), VerdictReason::NoCleanRoom);

    // The same tree, with the clean-room pass S5.5 would have recorded.
    let skill = fixture
        .catalog()
        .show("python-skill")
        .ok_or("the fixture lost its Python skill")?;
    let path = fixture
        .root()
        .join(crate::replen_skills::lifecycle::lifecycle_dir())
        .join("trust/python-skill.toml");
    fs::create_dir_all(path.parent().ok_or("no trust directory")?)?;
    TrustMaterial::of(skill)?
        .with_clean_room(CleanRoom::Passed)
        .write(&path)?;

    let with = fixture.compile(&traces)?;
    let epsilon = class(&with, "epsilon");
    assert_eq!(epsilon.status(), Status::Covered, "{epsilon:?}");
    assert_eq!(epsilon.reason(), VerdictReason::Proven);
    Ok(())
}

#[test]
fn material_changed_since_the_pass_is_stale() -> TestResult {
    let fixture = Fixture::new()?;
    let traces = fixture_traces();
    let skill = fixture
        .catalog()
        .show("covered-skill")
        .ok_or("the fixture lost its covered skill")?;
    let path = fixture
        .root()
        .join(crate::replen_skills::lifecycle::lifecycle_dir())
        .join("trust/covered-skill.toml");
    fs::create_dir_all(path.parent().ok_or("no trust directory")?)?;
    TrustMaterial::of(skill)?
        .with_clean_room(CleanRoom::Passed)
        .write(&path)?;
    let passed = fixture.compile(&traces)?;
    assert_eq!(class(&passed, "alpha").status(), Status::Covered);

    // One byte of the declaration, after the pass recorded its digest.
    let declaration = fixture
        .catalog()
        .show("covered-skill")
        .ok_or("the fixture lost its covered skill")?
        .path()
        .to_path_buf();
    let mut body = fs::read_to_string(&declaration)?;
    body.push_str("\n# a later edit\n");
    fs::write(&declaration, body)?;

    let changed = fixture.compile(&traces)?;
    let alpha = class(&changed, "alpha");
    assert_eq!(alpha.status(), Status::Stale, "{alpha:?}");
    assert_eq!(alpha.reason(), VerdictReason::MaterialChanged);
    Ok(())
}

#[test]
fn an_unclassified_trace_counts_against_the_target() -> TestResult {
    let fixture = Fixture::new()?;
    let mut traces = fixture_traces();
    traces.push(Trace::new("u1", "somewhere no rule reaches").with_paths(["nowhere/at/all.rs"]));
    let coverage = fixture.compile(&traces)?;
    assert_eq!(coverage.unclassified(), 1);
    assert_eq!(coverage.target().total, 9);
    assert_eq!(coverage.target().covered, 2);
    assert!(
        coverage
            .to_markdown()
            .contains("1 recorded sessions matched no class rule"),
        "the report must say the sessions it could not classify"
    );
    Ok(())
}

#[test]
fn a_named_skill_that_is_not_installed_is_missing() -> TestResult {
    let fixture = Fixture::new()?;
    let mut traces = Traces::new();
    for id in ["n1", "n2"] {
        traces.push(
            Trace::new(id, "the delta job")
                .with_paths(["area/delta/one.rs"])
                .with_skills(["retired-skill"]),
        );
    }
    let coverage = fixture.compile(&traces)?;
    let delta = class(&coverage, "delta");
    assert_eq!(delta.status(), Status::Missing, "{delta:?}");
    assert_eq!(
        delta.uninstalled(),
        vec!["retired-skill".to_owned()],
        "the report names the skill that was asked for and is not there"
    );
    Ok(())
}

#[test]
fn the_rules_table_order_is_the_priority() -> TestResult {
    let first = ClassRules::new(vec![
        ClassRule::new("one").with_paths(["crates/"]),
        ClassRule::new("two").with_paths(["crates/replen-graph/"]),
    ]);
    let second = ClassRules::new(vec![
        ClassRule::new("two").with_paths(["crates/replen-graph/"]),
        ClassRule::new("one").with_paths(["crates/"]),
    ]);
    let trace = Trace::new("t", "task").with_paths(["crates/replen-graph/src/lib.rs"]);
    assert_eq!(first.classify(&trace), Some("one"));
    assert_eq!(second.classify(&trace), Some("two"));
    assert_ne!(
        first.hash(),
        second.hash(),
        "the order is part of the table"
    );
    Ok(())
}

#[test]
fn a_rule_matches_a_path_prefix_a_label_or_a_word() -> TestResult {
    let by_path = ClassRule::new("p").with_paths(["crates/replen-graph/"]);
    let by_label = ClassRule::new("l").with_labels(["kind/docs"]);
    let by_word = ClassRule::new("w").with_words(["overload"]);
    let trace = Trace::new("t", "An overload of load")
        .with_paths(["crates/replen-graph/src/model.rs"])
        .with_labels(["kind/docs"]);
    assert!(by_path.matches(&trace));
    assert!(by_label.matches(&trace));
    assert!(by_word.matches(&trace));
    assert!(
        !ClassRule::new("n")
            .with_words(["overloads"])
            .matches(&trace)
    );
    Ok(())
}

#[test]
fn the_trace_file_is_canonical_and_refuses_a_wrong_shape() -> TestResult {
    let traces = fixture_traces();
    let rendered = traces.render();
    let parsed = Traces::parse(&rendered)?;
    assert_eq!(parsed, traces, "a canonical file round-trips");
    assert_eq!(parsed.render(), rendered);
    assert_eq!(parsed.hash(), traces.hash());

    let wrong_format = rendered.replacen(TRACES_FORMAT, "something else", 1);
    assert!(matches!(
        Traces::parse(&wrong_format),
        Err(CoverageError::Parse { .. })
    ));

    let truncated = rendered.lines().take(4).collect::<Vec<_>>().join("\n");
    let refused = Traces::parse(&truncated);
    assert!(
        matches!(refused, Err(CoverageError::Parse { .. })),
        "a truncated file must be refused rather than read as a smaller board"
    );

    let duplicated = format!("{rendered}{}", rendered.lines().nth(1).ok_or("no row")?);
    let header = format!(
        "{{\"format\":\"{TRACES_FORMAT}\",\"sessions\":{}}}",
        traces.len() + 1
    );
    let with_duplicate = duplicated.replacen(
        &rendered.lines().next().ok_or("no header")?.to_owned(),
        &header,
        1,
    );
    assert!(
        matches!(
            Traces::parse(&with_duplicate),
            Err(CoverageError::Parse { .. })
        ),
        "two traces with one id are one session counted twice"
    );

    assert!(Traces::parse("").is_err(), "an empty file has no header");
    Ok(())
}

#[test]
fn the_committed_report_check_refuses_drift() -> TestResult {
    let fixture = Fixture::new()?;
    let coverage = fixture.compile(&fixture_traces())?;
    let root = TempDir::new("coverage-report")?;
    coverage.write(root.path())?;
    coverage.check(root.path())?;
    // A second write over an identical file leaves it alone.
    coverage.write(root.path())?;

    let markdown = root.path().join(super::MARKDOWN);
    let mut text = fs::read_to_string(&markdown)?;
    text = text.replace("Skill coverage", "Skill coverage, edited by hand");
    fs::write(&markdown, text)?;
    match coverage.check(root.path()) {
        Err(CoverageError::Drift { path, detail }) => {
            assert_eq!(path, markdown);
            assert!(detail.contains("line 2"), "{detail}");
        }
        other => panic!("a hand-edited report must drift, got {other:?}"),
    }
    Ok(())
}

#[test]
fn the_report_names_the_target_the_gaps_and_the_orphans() -> TestResult {
    let fixture = Fixture::new()?;
    let coverage = fixture.compile(&fixture_traces())?;
    let markdown = coverage.to_markdown();
    assert!(markdown.starts_with("<!-- generated by `"), "{markdown}");
    assert!(markdown.contains("**25.0%**"), "{markdown}");
    assert!(
        markdown.contains("`stale`: `beta` (2 sessions)"),
        "{markdown}"
    );
    assert!(
        markdown.contains("`missing`: `delta` (2 sessions)"),
        "{markdown}"
    );
    assert!(
        markdown.contains("`unknown`: `epsilon` (2 sessions)"),
        "{markdown}"
    );
    assert!(
        markdown.contains("| 1 | beta | 2 | `stale` |"),
        "{markdown}"
    );
    assert!(
        markdown.contains("| 2 | delta | 2 | `missing` |"),
        "{markdown}"
    );
    assert!(markdown.contains("| orphan-skill | test |"), "{markdown}");
    assert!(markdown.contains(coverage.traces_hash()), "{markdown}");

    let json = coverage.to_json();
    assert!(json.ends_with("}\n"), "{json}");
    assert!(json.contains("\"permille\":250"), "{json}");
    assert!(json.contains("\"unclassified\":0"), "{json}");
    Ok(())
}

#[test]
fn the_matrix_rows_cover_every_class_and_every_orphan() -> TestResult {
    let fixture = Fixture::new()?;
    let coverage = fixture.compile(&fixture_traces())?;
    let rows = coverage.rows();
    assert_eq!(
        rows.len(),
        coverage.classes().len() + coverage.orphans().len()
    );
    assert_eq!(rows.iter().filter(|row| row.sessions() > 0).count(), 4);
    assert!(rows.iter().any(|row| row.status() == Status::Orphaned));
    Ok(())
}

#[test]
fn the_builtin_table_classifies_this_repository_s_areas() -> TestResult {
    let rules = ClassRules::builtin();
    let trace = |paths: &[&str]| Trace::new("t", "a task").with_paths(paths);
    assert_eq!(
        rules.classify(&trace(&["crates/replen-tui/src/app.rs"])),
        Some("human surface")
    );
    assert_eq!(
        rules.classify(&trace(&["crates/replen-graph/src/lib.rs"])),
        Some("knowledge and graph")
    );
    assert_eq!(
        rules.classify(&trace(&["scripts/coord/dispatch.py"])),
        Some("coordinator and gates")
    );
    assert_eq!(
        rules.classify(&trace(&["docs/_meta/skill-coverage.md"])),
        Some("docs and records")
    );
    assert_eq!(
        rules.classify(&trace(&["python/replen_runtime/runtime.py"])),
        Some("python runtime")
    );
    assert_eq!(
        rules.classify(&trace(&["Cargo.toml"])),
        Some("build and census")
    );
    assert_eq!(
        rules.classify(&trace(&["a/path/no/rule/knows"])),
        None,
        "an unclassified trace is never guessed at"
    );
    Ok(())
}
