//! The resolution contract, as tests.
//!
//! Each test here is one sentence of `docs/permissions.md` made executable. The
//! five that matter most are the ones the item names: a rule wins only by
//! governing a strict subset, `deny` beats `allow` where nothing does, a role
//! cannot widen, a path escape is refused, and `explain` names the winner and
//! the alternatives.
//!
//! Two rules govern the file:
//!
//! - No test depends on host state. Every root is a directory the test creates
//!   and removes; `Broker::new` refuses one that does not exist, so a fixture
//!   root has to be real.
//! - No test asserts on a rendered message it does not need. Where a message is
//!   asserted on, it is the part an operator acts on: the action, the resource,
//!   the scope, the pattern.

#![cfg(unix)]

use std::error::Error;
use std::path::{Path, PathBuf};

use automata_permissions::{
    Action, Answer, Authority, Broker, CandidateOutcome, Combined, CommandResource, Consumed,
    Decision, Grant, Lifetimes, McpTarget, PathResource, Pattern, PermissionError, Policy,
    Principal, Request, Resource, Rule, Scope,
};
use automata_testkit::TempDir;

/// The lifetimes a test answer uses: a minute for the transient answers, an
/// hour for a workspace one. Nothing here reads a clock.
const LIFETIMES: Lifetimes = Lifetimes {
    once_ms: 60_000,
    session_ms: 60_000,
    workspace_ms: 3_600_000,
};

type TestResult = Result<(), Box<dyn Error>>;

/// A workspace root for a test that needs one, created and removed by the test.
///
/// `Broker::new` resolves the root once and refuses one it cannot canonicalize,
/// so a broker can no longer be built over a path that does not exist: the root
/// would have to be stored as written, and a symlink could take its place
/// afterwards. That refusal is the point, so every test that builds a broker
/// gets a real directory.
fn ws() -> Result<TempTree, Box<dyn Error>> {
    TempTree::new()
}

/// A temporary tree the test creates and removes.
///
/// The directory is [`automata_testkit::TempDir`]: it is created under the shared
/// fixture root - `AUTOMATA_TEST_TMPDIR`, or `/tmp/opencode` - and its removal
/// raises, because a cleanup that cannot fail is a leak that reports as a pass.
struct TempTree {
    dir: TempDir,
}

impl TempTree {
    fn new() -> Result<TempTree, Box<dyn Error>> {
        Ok(TempTree {
            dir: TempDir::new("permissions")?,
        })
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    fn dir(&self, name: &str) -> std::io::Result<PathBuf> {
        let path = self.dir.join(name);
        std::fs::create_dir_all(&path)?;
        Ok(path)
    }
}

type PolicyResult = Result<Policy, Box<dyn Error>>;

fn workspace_policy() -> PolicyResult {
    Policy::build(
        Scope::Workspace,
        vec![
            Rule::new(
                Action::FsWrite,
                Pattern::any(),
                Decision::Ask,
                Scope::Workspace,
            ),
            Rule::glob(Action::FsWrite, ".git/**", Decision::Deny, Scope::Workspace)?,
            Rule::new(
                Action::FsRead,
                Pattern::any(),
                Decision::Allow,
                Scope::Workspace,
            ),
        ],
    )
    .map_err(Into::into)
}

#[test]
fn deny_beats_allow_at_equal_specificity() -> TestResult {
    let ws = ws()?;
    // Two rules, the same pattern, the same scope, the same action: one allows
    // and one denies. Specificity cannot break the tie, so restrictiveness
    // does.
    let policy = Policy::build(
        Scope::Workspace,
        vec![
            Rule::exact(
                Action::FsWrite,
                ".git/config",
                Decision::Allow,
                Scope::Workspace,
            ),
            Rule::exact(
                Action::FsWrite,
                ".git/config",
                Decision::Deny,
                Scope::Workspace,
            ),
        ],
    )?;
    let broker = Broker::new(ws.path())?.with_policy(policy);
    let request = Request::parse("fs.write", ".git/config", ws.path())?;
    let explanation = broker.decide(&request, 0, &Consumed::none());
    assert_eq!(explanation.decision(), Decision::Deny);
    assert_eq!(explanation.code(), Some("permission.denied"));

    // And the same tie across scopes: the wide scope allows, the narrow one
    // denies, and the meet keeps the denial.
    let global = Policy::build(
        Scope::Global,
        vec![Rule::exact(
            Action::FsWrite,
            ".git/config",
            Decision::Allow,
            Scope::Global,
        )],
    )?;
    let workspace = Policy::build(
        Scope::Workspace,
        vec![Rule::exact(
            Action::FsWrite,
            ".git/config",
            Decision::Deny,
            Scope::Workspace,
        )],
    )?;
    let broker = Broker::new(ws.path())?
        .with_policy(global)
        .with_policy(workspace);
    assert_eq!(
        broker.decide(&request, 0, &Consumed::none()).decision(),
        Decision::Deny
    );

    // Ask loses to deny where neither rule is narrower, too.
    let policy = Policy::build(
        Scope::Workspace,
        vec![
            Rule::exact(
                Action::FsWrite,
                ".git/config",
                Decision::Ask,
                Scope::Workspace,
            ),
            Rule::exact(
                Action::FsWrite,
                ".git/config",
                Decision::Deny,
                Scope::Workspace,
            ),
        ],
    )?;
    let broker = Broker::new(ws.path())?.with_policy(policy);
    assert_eq!(
        broker.decide(&request, 0, &Consumed::none()).decision(),
        Decision::Deny
    );
    Ok(())
}

#[test]
fn most_specific_wins_exact_beats_a_glob() -> TestResult {
    let ws = ws()?;
    let policy = Policy::build(
        Scope::Workspace,
        vec![
            Rule::glob(Action::FsWrite, "**", Decision::Ask, Scope::Workspace)?,
            Rule::exact(
                Action::FsWrite,
                ".git/config",
                Decision::Allow,
                Scope::Workspace,
            ),
        ],
    )?;
    let broker = Broker::new(ws.path())?.with_policy(policy);
    let exact = Request::parse("fs.write", ".git/config", ws.path())?;
    let other = Request::parse("fs.write", "src/main.rs", ws.path())?;
    assert_eq!(
        broker.decide(&exact, 0, &Consumed::none()).decision(),
        Decision::Allow,
        "the exact rule wins over the glob"
    );
    assert_eq!(
        broker.decide(&other, 0, &Consumed::none()).decision(),
        Decision::Ask,
        "the glob still governs everything else"
    );

    // Two globs, one of which governs a strict subset of the other:
    // `src/**` is inside `**/**`, so the deny answers for anything under src
    // and the broader ask still governs everything else.
    let policy = Policy::build(
        Scope::Workspace,
        vec![
            Rule::glob(Action::FsWrite, "**/**", Decision::Ask, Scope::Workspace)?,
            Rule::glob(Action::FsWrite, "src/**", Decision::Deny, Scope::Workspace)?,
        ],
    )?;
    let broker = Broker::new(ws.path())?.with_policy(policy);
    let in_src = Request::parse("fs.write", "src/main.rs", ws.path())?;
    assert_eq!(
        broker.decide(&in_src, 0, &Consumed::none()).decision(),
        Decision::Deny
    );
    Ok(())
}

#[test]
fn a_broader_allow_never_beats_a_narrower_deny() -> TestResult {
    let ws = ws()?;
    // `prefix "src"` governs `src` and everything under it; `glob "src/**"`
    // governs only what is under it. The glob is the narrower set, so the deny
    // must win for a file in `src`.
    let policy = Policy::build(
        Scope::Workspace,
        vec![
            Rule::prefix(Action::FsWrite, "src", Decision::Allow, Scope::Workspace),
            Rule::glob(Action::FsWrite, "src/**", Decision::Deny, Scope::Workspace)?,
        ],
    )?;
    let broker = Broker::new(ws.path())?.with_policy(policy);
    let in_src = broker.check("fs.write", "src/main.rs", 0, &Consumed::none());
    assert_eq!(
        in_src.decision(),
        Decision::Deny,
        "a prefix allow must not defeat a glob deny over the same stem: {in_src}"
    );

    // The empty prefix is the same hole one level up: `prefix "/"` trims to the
    // empty string and matches everything, so it must rank as `Any` and lose to
    // any glob that names part of the tree.
    let policy = Policy::build(
        Scope::Workspace,
        vec![
            Rule::prefix(Action::FsWrite, "/", Decision::Allow, Scope::Workspace),
            Rule::glob(Action::FsWrite, ".git/**", Decision::Deny, Scope::Workspace)?,
        ],
    )?;
    let broker = Broker::new(ws.path())?.with_policy(policy);
    let config = broker.check("fs.write", ".git/config", 0, &Consumed::none());
    assert_eq!(
        config.decision(),
        Decision::Deny,
        "an allow over everything must not defeat a deny over .git: {config}"
    );
    Ok(())
}

#[test]
fn a_deny_inside_an_allowed_tree_survives_the_tie_break() -> TestResult {
    let ws = ws()?;
    // The ordinary shape of a real policy: allow a tree, deny a file pattern
    // inside it. `src/**/*.gen.rs` governs a strict subset of `src/**`, so the
    // deny is the narrower rule and answers for generated files. (The second
    // half of this test swaps the decisions, and there the narrower allow is
    // what wins - containment orders the pair, and the narrower rule answers
    // whichever decision it carries.)
    let allow_tree_deny_inside = Policy::build(
        Scope::Workspace,
        vec![
            Rule::glob(Action::FsWrite, "src/**", Decision::Allow, Scope::Workspace)?,
            Rule::glob(
                Action::FsWrite,
                "src/**/*.gen.rs",
                Decision::Deny,
                Scope::Workspace,
            )?,
        ],
    )?;
    let broker = Broker::new(ws.path())?.with_policy(allow_tree_deny_inside);
    let generated = broker.check("fs.write", "src/a/x.gen.rs", 0, &Consumed::none());
    assert_eq!(
        generated.decision(),
        Decision::Deny,
        "the deny inside the allowed tree must survive: {generated}"
    );
    assert_eq!(
        broker
            .check("fs.write", "src/a/x.rs", 0, &Consumed::none())
            .decision(),
        Decision::Allow,
        "the tree is still allowed"
    );

    // The same pair the other way round. `src/**/*.gen.rs` governs a strict
    // subset of `src/**`, so the allow is the more specific rule and it
    // answers: the operator wrote "generated files are allowed" and the broader
    // deny does not override a narrower allow. An earlier round asked for `Deny`
    // here on the reasoning that "the broader deny still wins", which is the
    // opposite of the containment rule this crate is built on - a broader rule
    // never beats a narrower one. Both directions are asserted so the asymmetry
    // is on the record.
    let allow_inside_deny_tree = Policy::build(
        Scope::Workspace,
        vec![
            Rule::glob(
                Action::FsWrite,
                "src/**/*.gen.rs",
                Decision::Allow,
                Scope::Workspace,
            )?,
            Rule::glob(Action::FsWrite, "src/**", Decision::Deny, Scope::Workspace)?,
        ],
    )?;
    let broker = Broker::new(ws.path())?.with_policy(allow_inside_deny_tree);
    let narrowed = broker.check("fs.write", "src/a/x.gen.rs", 0, &Consumed::none());
    assert_eq!(
        narrowed.decision(),
        Decision::Allow,
        "the narrower allow answers, and the broader deny is dominated: {narrowed}"
    );
    assert_eq!(
        broker
            .check("fs.write", "src/a/x.rs", 0, &Consumed::none())
            .decision(),
        Decision::Deny,
        "outside the narrower pattern the deny still answers"
    );

    // And a genuinely narrower allow still wins over a broader deny: the stem
    // separates them, so this is containment and not a tie.
    let narrow_allow = Policy::build(
        Scope::Workspace,
        vec![
            Rule::glob(Action::FsWrite, "src/**", Decision::Deny, Scope::Workspace)?,
            Rule::glob(
                Action::FsWrite,
                "src/keep/**",
                Decision::Allow,
                Scope::Workspace,
            )?,
        ],
    )?;
    let broker = Broker::new(ws.path())?.with_policy(narrow_allow);
    assert_eq!(
        broker
            .check("fs.write", "src/keep/a.rs", 0, &Consumed::none())
            .decision(),
        Decision::Allow,
        "a longer stem is a smaller set, so the allow is the specific rule"
    );
    assert_eq!(
        broker
            .check("fs.write", "src/other/a.rs", 0, &Consumed::none())
            .decision(),
        Decision::Deny
    );
    Ok(())
}

#[test]
fn a_symlink_with_a_dotdot_target_inside_the_root_is_allowed() -> TestResult {
    // The shape of `node_modules/.bin`: a directory of links, each pointing at
    // `../<package>/bin/<tool>`. Refusing the `..` the caller never wrote would
    // refuse every such tree.
    let tree = TempTree::new()?;
    let root = tree.dir("workspace")?;
    let bin = root.join("node_modules").join(".bin");
    std::fs::create_dir_all(&bin)?;
    let real = root.join("node_modules/typescript/bin");
    std::fs::create_dir_all(&real)?;
    std::fs::write(real.join("tsc"), b"fixture")?;
    std::os::unix::fs::symlink("../typescript/bin/tsc", bin.join("tsc"))?;

    let broker = Broker::new(&root)?;
    let explanation = broker.check("fs.read", "node_modules/.bin/tsc", 0, &Consumed::none());
    assert_eq!(
        explanation.decision(),
        Decision::Allow,
        "a link with a `..` target that stays inside the root is contained: {explanation}"
    );
    assert!(
        explanation.refusal().is_none(),
        "no refusal names a `..` the caller never wrote: {explanation}"
    );

    // And the same target form climbing out of the root is still refused, so
    // resolving `..` did not weaken the check it defers to.
    let outside = tree.dir("outside")?;
    std::fs::write(outside.join("secret"), b"fixture")?;
    std::fs::create_dir_all(root.join("escape"))?;
    std::os::unix::fs::symlink("../../outside/secret", root.join("escape/link"))?;
    let escaped = broker.check("fs.read", "escape/link", 0, &Consumed::none());
    assert_eq!(
        escaped.decision(),
        Decision::Deny,
        "a `..` target that climbs out is refused on the resolved path: {escaped}"
    );
    assert!(
        escaped
            .refusal()
            .is_some_and(|why| why.contains("path.outside_workspace")),
        "{escaped}"
    );
    Ok(())
}

#[test]
fn a_role_cannot_widen_the_workspace() -> TestResult {
    let ws = ws()?;
    let workspace = workspace_policy()?;
    // The role tries to widen: it allows everything, and it tries to allow the
    // git config the workspace denies.
    let role = Policy::build(
        Scope::Role,
        vec![
            Rule::new(
                Action::FsWrite,
                Pattern::any(),
                Decision::Allow,
                Scope::Role,
            ),
            Rule::exact(Action::FsWrite, ".git/config", Decision::Allow, Scope::Role),
        ],
    )?;

    let workspace_only = Broker::new(ws.path())?.with_policy(workspace.clone());
    let with_role = Broker::new(ws.path())?
        .with_policy(workspace.clone())
        .with_policy(role.clone());

    let specs = [
        ".git/config",
        ".git/HEAD",
        "src/main.rs",
        "README.md",
        "target/debug/automatad",
    ];
    for spec in specs {
        let request = Request::parse("fs.write", spec, ws.path())?;
        let base = workspace_only
            .decide(&request, 0, &Consumed::none())
            .decision();
        let widened = with_role.decide(&request, 0, &Consumed::none()).decision();
        assert!(
            widened >= base,
            "{spec}: the role widened {base} to {widened}"
        );
    }

    let config = Request::parse("fs.write", ".git/config", ws.path())?;
    assert_eq!(
        with_role.decide(&config, 0, &Consumed::none()).decision(),
        Decision::Deny,
        "a role cannot allow what the workspace denies"
    );

    // The same guarantee at the type level: the effective answer is the meet of
    // the layers, and a computed role policy is a subset of the workspace one.
    let combined = Combined::new().with(workspace.clone()).with(role);
    assert_eq!(
        combined.decide(&config),
        workspace
            .opinion(&config)
            .unwrap_or_else(|| config.action().default_decision())
            .meet(Decision::Allow)
    );
    let narrowed = workspace.with_rule(Rule::new(
        Action::FsWrite,
        Pattern::any(),
        Decision::Deny,
        Scope::Workspace,
    ))?;
    assert!(narrowed.is_subset_of(&workspace));
    assert!(!workspace.is_subset_of(&narrowed));
    Ok(())
}

#[test]
fn a_path_escape_is_refused() -> TestResult {
    let ws = ws()?;
    let broker = Broker::new(ws.path())?;

    // A relative climb.
    let climb = broker.check("fs.read", "../../etc/passwd", 0, &Consumed::none());
    assert_eq!(climb.decision(), Decision::Deny);
    assert!(
        climb
            .refusal()
            .is_some_and(|why| why.contains("path.invalid"))
    );

    // An absolute path outside the root.
    let absolute = broker.check("fs.write", "/etc/hosts", 0, &Consumed::none());
    assert_eq!(absolute.decision(), Decision::Deny);
    assert!(
        absolute
            .refusal()
            .is_some_and(|why| why.contains("path.outside_workspace"))
    );

    // A symlink that points out of the root, on a tree the test owns.
    let tree = TempTree::new()?;
    let outside = tree.dir("outside")?;
    std::fs::write(outside.join("secret"), b"fixture")?;
    let root = tree.dir("workspace")?;
    std::fs::create_dir_all(root.join("inside"))?;
    std::os::unix::fs::symlink(&outside, root.join("escape"))?;

    let broker = Broker::new(&root)?;
    let contained = broker.check("fs.read", "inside/../inside", 0, &Consumed::none());
    assert_eq!(contained.decision(), Decision::Deny, "the climb is refused");

    let through_link = broker.check("fs.read", "escape/secret", 0, &Consumed::none());
    assert_eq!(
        through_link.decision(),
        Decision::Deny,
        "a symlink out of the root is refused"
    );
    assert!(
        through_link
            .refusal()
            .is_some_and(|why| why.contains("path.outside_workspace")),
        "{through_link}"
    );

    // The same path without the link is allowed, so the refusal is about the
    // escape and not about the shape of the path.
    let ok = broker.check("fs.read", "inside", 0, &Consumed::none());
    assert_eq!(ok.decision(), Decision::Allow);
    Ok(())
}

#[test]
fn a_dangling_symlink_out_of_the_root_is_refused() -> TestResult {
    // The case a lexical fallback gets wrong. `escape -> <outside>/newfile`,
    // where `newfile` does not exist: `canonicalize` fails, so a resolver that
    // gives up and keeps the link's own name answers "workspace/escape", which
    // is inside the root by spelling and outside it by behaviour.
    let tree = TempTree::new()?;
    let outside = tree.dir("outside")?;
    let target = outside.join("newfile");
    let root = tree.dir("workspace")?;
    std::os::unix::fs::symlink(&target, root.join("escape"))?;

    let broker = Broker::new(&root)?;
    let explanation = broker.check("fs.write", "escape", 0, &Consumed::none());
    assert_eq!(
        explanation.decision(),
        Decision::Deny,
        "a dangling link out of the root must be denied, not asked: {explanation}"
    );
    assert!(
        explanation
            .refusal()
            .is_some_and(|why| why.contains("path.outside_workspace")),
        "the refusal names the escape: {explanation}"
    );

    // And nothing was created through it: the refusal is before any syscall.
    assert!(
        !target.exists(),
        "a write through the link must not create the file it points at"
    );

    // The same link reached one level down is refused too, so the check is on
    // the resolved path and not on the last component.
    let nested = broker.check("fs.write", "escape/../escape", 0, &Consumed::none());
    assert_eq!(nested.decision(), Decision::Deny);
    Ok(())
}

#[test]
fn a_symlink_that_stays_inside_the_root_is_allowed() -> TestResult {
    let tree = TempTree::new()?;
    let root = tree.dir("workspace")?;
    std::fs::create_dir_all(root.join("real"))?;
    std::os::unix::fs::symlink(root.join("real"), root.join("link"))?;

    let broker = Broker::new(&root)?;
    let explanation = broker.check("fs.read", "link", 0, &Consumed::none());
    assert_eq!(
        explanation.decision(),
        Decision::Allow,
        "a link that resolves inside the root is contained: {explanation}"
    );
    Ok(())
}

#[test]
fn explain_names_the_winning_rule_and_the_alternatives() -> TestResult {
    let ws = ws()?;
    let global = Policy::build(
        Scope::Global,
        vec![Rule::new(
            Action::FsWrite,
            Pattern::any(),
            Decision::Allow,
            Scope::Global,
        )],
    )?;
    let workspace = workspace_policy()?;
    let broker = Broker::new(ws.path())?
        .with_policy(workspace)
        .with_policy(global);

    let explanation = broker.check("fs.write", ".git/config", 0, &Consumed::none());
    assert_eq!(explanation.decision(), Decision::Deny);
    assert_eq!(explanation.default_decision(), Some(Decision::Ask));

    let winner = explanation.winner();
    assert_eq!(
        winner.map(|candidate| candidate.rule().pattern().as_str()),
        Some(".git/**"),
        "the winning rule is the deny"
    );
    assert_eq!(
        winner.map(|candidate| candidate.rule().scope()),
        Some(Scope::Workspace)
    );

    let alternatives = explanation.alternatives();
    assert_eq!(alternatives.len(), 2, "the two allows are both named");
    assert!(
        alternatives
            .iter()
            .any(|candidate| candidate.outcome() == CandidateOutcome::LessRestrictive),
        "an allow that lost to the meet is named as less restrictive"
    );
    assert!(
        alternatives
            .iter()
            .any(|candidate| candidate.rule().scope() == Scope::Global),
        "the global rule that lost is named, with its scope"
    );

    let rendered = explanation.to_string();
    for expected in ["fs.write .git/config -> deny", "winner", "default    ask"] {
        assert!(
            rendered.contains(expected),
            "{expected} missing from:\n{rendered}"
        );
    }
    assert!(rendered.contains(".git/**"), "{rendered}");
    assert!(rendered.contains("global"), "{rendered}");
    Ok(())
}

/// The library-level substitute for
/// `cargo run -q -p automata-cli -- permissions explain fs.write .git/config`.
///
/// `automata-cli` has no `permissions` verb and is outside this item's scope, so the
/// command cannot run. This test drives the same call the verb will drive and
/// asserts on the same facts: the decision, the winning rule, and the fact that
/// the answer is explainable at all.
#[test]
fn explain_fs_write_of_the_git_config_names_the_winning_rule() -> TestResult {
    let ws = ws()?;
    let broker = Broker::new(ws.path())?.with_policy(workspace_policy()?);
    let explanation = broker.check("fs.write", ".git/config", 0, &Consumed::none());
    assert_eq!(explanation.decision(), Decision::Deny);
    assert_eq!(explanation.code(), Some("permission.denied"));
    assert!(explanation.winner().is_some());
    assert_eq!(
        explanation
            .winner()
            .map(|candidate| candidate.rule().pattern().as_str()),
        Some(".git/**")
    );
    Ok(())
}

#[test]
fn an_answer_can_release_an_ask_but_never_a_deny() -> TestResult {
    let ws = ws()?;
    let broker = Broker::new(ws.path())?.with_policy(workspace_policy()?);

    // The ask becomes a question, and a session answer releases it for exactly
    // this resource.
    let asked = broker.check("fs.write", "src/main.rs", 0, &Consumed::none());
    assert_eq!(asked.decision(), Decision::Ask);
    let question = asked.question();
    assert!(question.is_some());
    let grant = question.and_then(|question| question.answer(Answer::Session, 1_000, LIFETIMES));
    let Some(grant) = grant else {
        return Err("a session answer must produce a grant".into());
    };

    let granted = Broker::new(ws.path())?
        .with_policy(workspace_policy()?)
        .with_grant(grant);
    let released = granted.check("fs.write", "src/main.rs", 2_000, &Consumed::none());
    assert_eq!(released.decision(), Decision::Allow);
    assert!(
        released.grant().is_some(),
        "the explanation names the grant"
    );
    assert!(
        released
            .alternatives()
            .iter()
            .any(|candidate| candidate.outcome() == CandidateOutcome::Overruled),
        "the ask it overruled is named"
    );

    // Another resource is not covered by the grant.
    assert_eq!(
        granted
            .check("fs.write", "src/lib.rs", 2_000, &Consumed::none())
            .decision(),
        Decision::Ask
    );
    // And it has expired later.
    assert_eq!(
        granted
            .check("fs.write", "src/main.rs", 61_000, &Consumed::none())
            .decision(),
        Decision::Ask
    );

    // A grant cannot release a deny, even when it names exactly the denied
    // resource. This is the guard in `Broker::decide` that only consults grants
    // when the answer is `ask`; without it a workspace answer flips a written
    // prohibition to `Allow`, which is the one widening the design forbids.
    let denial = broker.check("fs.write", ".git/config", 0, &Consumed::none());
    assert_eq!(denial.decision(), Decision::Deny);
    assert!(denial.question().is_none(), "a deny asks nothing");

    let denied = Request::parse("fs.write", ".git/config", ws.path())?;
    let forbidden = Resource::Path(PathResource::normalize(".git/config", ws.path())?);
    let blanket = Grant::workspace(Action::FsWrite, &forbidden, 60_000);
    let with_blanket = Broker::new(ws.path())?
        .with_policy(workspace_policy()?)
        .with_grant(blanket);
    let still_denied = with_blanket.decide(&denied, 0, &Consumed::none());
    assert_eq!(
        still_denied.decision(),
        Decision::Deny,
        "a grant must never relax a deny: {still_denied}"
    );
    assert!(
        still_denied.grant().is_none(),
        "no grant is reported as applied when the answer is a deny"
    );
    Ok(())
}

#[test]
fn a_once_answer_authorises_exactly_one_decision() -> TestResult {
    let ws = ws()?;
    let grant = Broker::new(ws.path())?
        .with_policy(workspace_policy()?)
        .check("fs.write", "src/main.rs", 1_000, &Consumed::none())
        .question()
        .and_then(|question| question.answer(Answer::Once, 1_000, LIFETIMES));
    let Some(grant) = grant else {
        return Err("a once answer must produce a grant".into());
    };
    assert_eq!(grant.uses_left(), Some(1));
    let id = grant.id();

    let broker = Broker::new(ws.path())?
        .with_policy(workspace_policy()?)
        .with_grant(grant);

    // The first call is released, and says which grant released it.
    let first = broker.check("fs.write", "src/main.rs", 2_000, &Consumed::none());
    assert_eq!(first.decision(), Decision::Allow);
    assert_eq!(first.grant().map(Grant::id), Some(id.clone()));

    // The caller records the use as an event, then passes the grown set to the
    // next call. The second call asks again: one use means one decision, and
    // the set is an argument so a caller cannot omit it by accident.
    let after_use = Consumed::none().with(id);
    let second = broker.check("fs.write", "src/main.rs", 3_000, &after_use);
    assert_eq!(
        second.decision(),
        Decision::Ask,
        "a spent once-grant must not authorise a second decision: {second}"
    );
    assert!(second.grant().is_none());

    // Ten calls in a row with an empty set are ten decisions, and that is why
    // the set is required rather than optional: the crate cannot tell a caller
    // that forgot from a caller that has genuinely not used anything yet, so it
    // makes the choice visible at every call site instead of hiding it behind a
    // builder method. `Explanation::grant` hands back the id to record.
    for at_ms in 2_000..2_010 {
        assert_eq!(
            broker
                .check("fs.write", "src/main.rs", at_ms, &Consumed::none())
                .decision(),
            Decision::Allow,
            "an empty set releases the grant at {at_ms}"
        );
    }

    // The broker itself stays a pure function: the same broker, request and set
    // give the same answer, which is what replay depends on.
    assert_eq!(
        broker.check("fs.write", "src/main.rs", 2_000, &Consumed::none()),
        first
    );

    // A session answer is not spent by one use, and still expires.
    let session = Broker::new(ws.path())?
        .with_policy(workspace_policy()?)
        .check("fs.write", "src/main.rs", 2_000, &Consumed::none())
        .question()
        .and_then(|question| question.answer(Answer::Session, 2_000, LIFETIMES));
    let Some(session) = session else {
        return Err("a session answer must produce a grant".into());
    };
    let session_broker = Broker::new(ws.path())?
        .with_policy(workspace_policy()?)
        .with_grant(session);
    for at_ms in [3_000, 4_000, 5_000] {
        assert_eq!(
            session_broker
                .check("fs.write", "src/main.rs", at_ms, &Consumed::none())
                .decision(),
            Decision::Allow,
            "a session grant is not spent by use"
        );
    }
    assert_eq!(
        session_broker
            .check("fs.write", "src/main.rs", 62_001, &Consumed::none())
            .decision(),
        Decision::Ask,
        "a session grant still expires"
    );
    Ok(())
}

#[test]
fn explain_never_claims_a_rule_decided_when_a_grant_did() -> TestResult {
    let ws = ws()?;
    // Two shapes, and the same requirement: the explanation must not credit a
    // rule with an answer a human gave, and must not say the class default
    // answered when a rule did ask.
    let global = Policy::build(
        Scope::Global,
        vec![Rule::new(
            Action::FsWrite,
            Pattern::any(),
            Decision::Allow,
            Scope::Global,
        )],
    )?;
    let asking = Broker::new(ws.path())?
        .with_policy(workspace_policy()?)
        .with_policy(global);

    // Shape one: an allow rule exists, the meet was `ask`, and a grant lifted
    // it. The allow rule did not decide, so it must not be the winner.
    let asked = asking.check("fs.write", "src/main.rs", 0, &Consumed::none());
    assert_eq!(asked.decision(), Decision::Ask);
    let grant = asked
        .question()
        .and_then(|question| question.answer(Answer::Session, 1_000, LIFETIMES));
    let Some(grant) = grant else {
        return Err("a session answer must produce a grant".into());
    };
    let released =
        asking
            .with_grant(grant)
            .check("fs.write", "src/main.rs", 2_000, &Consumed::none());
    assert_eq!(released.decision(), Decision::Allow);
    assert!(
        released.winner().is_none(),
        "no rule produced the allow; the grant did: {released}"
    );
    let rendered = released.to_string();
    assert!(rendered.contains("grant released it"), "{rendered}");
    assert!(!rendered.contains("class default answered"), "{rendered}");
    assert!(
        released
            .alternatives()
            .iter()
            .any(|candidate| candidate.outcome() == CandidateOutcome::Overruled),
        "the rule that asked is named as overruled: {rendered}"
    );

    // Shape two: no rule at all, the class default asked, and a grant lifted
    // it. The explanation must not say a rule answered, nor that the default
    // did.
    let bare = Broker::new(ws.path())?;
    let asked = bare.check("fs.write", "notes.md", 0, &Consumed::none());
    let grant = asked
        .question()
        .and_then(|question| question.answer(Answer::Once, 1_000, LIFETIMES));
    let Some(grant) = grant else {
        return Err("a once answer must produce a grant".into());
    };
    let released = bare
        .with_grant(grant)
        .check("fs.write", "notes.md", 2_000, &Consumed::none());
    assert_eq!(released.decision(), Decision::Allow);
    assert!(released.winner().is_none());
    let rendered = released.to_string();
    assert!(rendered.contains("grant released it"), "{rendered}");
    assert!(!rendered.contains("class default answered"), "{rendered}");
    Ok(())
}

#[test]
fn a_headless_ask_is_a_denial() -> TestResult {
    let ws = ws()?;
    let broker = Broker::new(ws.path())?.with_policy(workspace_policy()?);
    let explanation = broker.check("fs.write", "src/main.rs", 0, &Consumed::none());
    assert_eq!(explanation.decision(), Decision::Ask);
    assert_eq!(explanation.settled(false), Decision::Deny);
    assert_eq!(explanation.settled(true), Decision::Ask);
    Ok(())
}

#[test]
fn the_default_is_safe_for_every_action_class() -> TestResult {
    let ws = ws()?;
    let broker = Broker::new(ws.path())?;
    for action in Action::ALL {
        let spec = match action.kind() {
            automata_permissions::ResourceKind::Path => "a.md",
            automata_permissions::ResourceKind::Command => "true",
            automata_permissions::ResourceKind::Network => "example.com",
            automata_permissions::ResourceKind::Mcp => "server/tool",
            automata_permissions::ResourceKind::Name if action == Action::ProcKill => "1234",
            automata_permissions::ResourceKind::Name => "a-name",
        };
        let explanation = broker.check(action.as_str(), spec, 0, &Consumed::none());
        assert!(
            explanation.refusal().is_none(),
            "{} should parse: {explanation}",
            action.as_str()
        );
        let decision = explanation.decision();
        match action.class() {
            automata_permissions::ActionClass::Read
            | automata_permissions::ActionClass::Release => {
                assert_eq!(decision, Decision::Allow, "{}", action.as_str());
            }
            automata_permissions::ActionClass::Mutate => {
                assert_eq!(decision, Decision::Ask, "{}", action.as_str());
            }
            automata_permissions::ActionClass::Network
            | automata_permissions::ActionClass::Spend
            | automata_permissions::ActionClass::Remote => {
                assert_eq!(decision, Decision::Deny, "{}", action.as_str());
            }
        }
    }
    Ok(())
}

#[test]
fn a_command_deny_over_arguments_is_not_inert() -> TestResult {
    let ws = ws()?;
    // The attestation's probe, now a test: `{allow proc.exec *, deny proc.exec
    // exact "cargo publish"}`. The argv form used to be matched on its program
    // alone, so the deny was inert and `cargo publish` resolved Allow.
    let policy = Policy::build(
        Scope::Workspace,
        vec![
            Rule::new(
                Action::ProcExec,
                Pattern::any(),
                Decision::Allow,
                Scope::Workspace,
            ),
            Rule::exact(
                Action::ProcExec,
                "cargo publish",
                Decision::Deny,
                Scope::Workspace,
            ),
        ],
    )?;
    let broker = Broker::new(ws.path())?.with_policy(policy);

    let publish = Request::new(
        Action::ProcExec,
        Resource::Command(CommandResource::new("cargo", &["publish".to_owned()])?),
    )?;
    let build = Request::new(
        Action::ProcExec,
        Resource::Command(CommandResource::new("cargo", &["build".to_owned()])?),
    )?;

    let denied = broker.decide(&publish, 0, &Consumed::none());
    assert_eq!(
        denied.decision(),
        Decision::Deny,
        "the argv form of `cargo publish` must be denied: {denied}"
    );
    assert_eq!(
        denied
            .winner()
            .map(|candidate| candidate.rule().pattern().as_str()),
        Some("cargo publish"),
        "the argument deny is the winning rule"
    );
    let allowed = broker.decide(&build, 0, &Consumed::none());
    assert_eq!(
        allowed.decision(),
        Decision::Allow,
        "the argument deny must not catch another argv: {allowed}"
    );

    // The spec form and the argv form are one normalized resource, so they
    // resolve identically - the argv form is not a second, weaker question.
    let from_spec = broker.check("proc.exec", "cargo publish", 0, &Consumed::none());
    assert_eq!(from_spec.request(), Some(&publish));
    assert_eq!(from_spec.decision(), denied.decision());
    let spec_build = broker.check("proc.exec", "cargo build", 0, &Consumed::none());
    assert_eq!(spec_build.request(), Some(&build));
    assert_eq!(spec_build.decision(), allowed.decision());

    // And the settings form of the same deny is live too: a config entry is a
    // glob over the same text, not a second matcher.
    let from_settings =
        Rule::from_setting("proc.exec:cargo publish", Decision::Deny, Scope::Workspace)?;
    assert!(from_settings.matches(&publish));
    assert!(!from_settings.matches(&build));
    Ok(())
}

#[test]
fn a_program_only_command_pattern_governs_every_argv() -> TestResult {
    let ws = ws()?;
    // Every allow written before arguments joined the match text names only the
    // program. It must still govern every argv of that program, or adding the
    // argument list to the text would silently stop matching it.
    let policy = Policy::build(
        Scope::Workspace,
        vec![Rule::exact(
            Action::ProcExec,
            "cargo",
            Decision::Allow,
            Scope::Workspace,
        )],
    )?;
    let broker = Broker::new(ws.path())?.with_policy(policy);
    for spec in ["cargo", "cargo build", "cargo publish --dry-run"] {
        let explanation = broker.check("proc.exec", spec, 0, &Consumed::none());
        assert_eq!(
            explanation.decision(),
            Decision::Allow,
            "a program-only allow must govern `{spec}`: {explanation}"
        );
    }
    // It governs that program and no other.
    assert_eq!(
        broker
            .check("proc.exec", "rustc build", 0, &Consumed::none())
            .decision(),
        Decision::Ask,
        "a program-only rule for `cargo` must not govern `rustc`"
    );
    Ok(())
}

#[test]
fn a_network_and_an_mcp_resource_are_normalized_before_matching() -> TestResult {
    let ws = ws()?;
    let policy = Policy::build(
        Scope::Workspace,
        vec![
            Rule::glob(
                Action::NetHttp,
                "https://**.example.com:443/**",
                Decision::Allow,
                Scope::Workspace,
            )?,
            Rule::exact(
                Action::McpCall,
                "knowledge/recall",
                Decision::Allow,
                Scope::Workspace,
            ),
        ],
    )?;
    let broker = Broker::new(ws.path())?.with_policy(policy);

    let upper = broker.check(
        "net.http",
        "HTTPS://API.Example.COM/v1",
        0,
        &Consumed::none(),
    );
    assert_eq!(
        upper.decision(),
        Decision::Allow,
        "the scheme and host are lowercased before matching: {upper}"
    );
    let other = broker.check(
        "net.http",
        "https://evil.example.org/v1",
        0,
        &Consumed::none(),
    );
    assert_eq!(other.decision(), Decision::Deny);

    let mcp = broker.check("mcp.call", "knowledge/recall", 0, &Consumed::none());
    assert_eq!(mcp.decision(), Decision::Allow);
    let other_tool = broker.check("mcp.call", "knowledge/write", 0, &Consumed::none());
    assert_eq!(other_tool.decision(), Decision::Deny);
    Ok(())
}

#[test]
fn resolution_is_deterministic_and_independent_of_insertion_order() -> TestResult {
    let ws = ws()?;
    let workspace = workspace_policy()?;
    let global = Policy::build(
        Scope::Global,
        vec![Rule::new(
            Action::FsWrite,
            Pattern::any(),
            Decision::Allow,
            Scope::Global,
        )],
    )?;

    // The same two layers, added in the two possible orders. The broker keeps
    // them in scope order, so the answer cannot depend on which call came
    // first.
    let wide_first = Broker::new(ws.path())?
        .with_policy(global.clone())
        .with_policy(workspace.clone());
    let narrow_first = Broker::new(ws.path())?
        .with_policy(workspace)
        .with_policy(global);

    for spec in [".git/config", "src/main.rs", "README.md"] {
        let request = Request::parse("fs.write", spec, ws.path())?;
        let once = wide_first.decide(&request, 0, &Consumed::none());
        let twice = wide_first.decide(&request, 0, &Consumed::none());
        assert_eq!(once, twice, "{spec}: the same call twice, same answer");
        assert_eq!(
            once,
            narrow_first.decide(&request, 0, &Consumed::none()),
            "{spec}: the answer does not depend on the order the scopes were added"
        );
    }
    Ok(())
}

#[test]
fn an_agent_cannot_perform_a_human_only_action_whatever_the_rules_say() -> TestResult {
    let ws = ws()?;
    // The policy allows everything, in every scope, for these actions. The
    // broker must refuse them anyway: a model may propose a plan edit or an
    // item transition and may never perform one.
    let permissive = Policy::build(
        Scope::Workspace,
        vec![
            Rule::new(
                Action::PlanWrite,
                Pattern::any(),
                Decision::Allow,
                Scope::Workspace,
            ),
            Rule::new(
                Action::PlanTransition,
                Pattern::any(),
                Decision::Allow,
                Scope::Workspace,
            ),
            Rule::new(
                Action::ItemTransition,
                Pattern::any(),
                Decision::Allow,
                Scope::Workspace,
            ),
        ],
    )?;
    let agent = Broker::new(ws.path())?.with_policy(permissive.clone());
    assert_eq!(agent.principal(), Principal::Agent);

    for (action, spec) in [
        ("plan.write", "plan-1"),
        ("plan.transition", "step-3"),
        ("item.transition", "F0.12"),
    ] {
        let explanation = agent.check(action, spec, 0, &Consumed::none());
        assert_eq!(
            explanation.decision(),
            Decision::Deny,
            "an agent must not perform {action}: {explanation}"
        );
        assert_eq!(
            explanation.authority(),
            Some(Authority::HumanOnly),
            "{action} is refused by authority, not by a rule"
        );
        assert!(
            explanation.winner().is_none(),
            "no rule was consulted, so no rule can be named"
        );
        assert!(
            explanation.alternatives().is_empty(),
            "not even the alternatives were read: the refusal precedes the policy"
        );
        assert!(explanation.to_string().contains("only a human"));

        // Nor does a grant help: the refusal is about the principal, so a
        // human's answer for this exact resource is not read either.
        let parsed = Action::parse(action)?;
        let resource = Resource::name(parsed, spec)?;
        let granted = agent
            .clone()
            .with_grant(Grant::workspace(parsed, &resource, 60_000));
        let with_grant = granted.check(action, spec, 0, &Consumed::none());
        assert_eq!(
            with_grant.decision(),
            Decision::Deny,
            "a grant must not make an agent a human: {with_grant}"
        );
        assert!(with_grant.grant().is_none());

        // A human may, and then the ordinary rules apply.
        let human = Broker::new(ws.path())?
            .with_policy(permissive.clone())
            .with_principal(Principal::Human);
        assert_eq!(
            human.check(action, spec, 0, &Consumed::none()).decision(),
            Decision::Allow,
            "a human may perform {action}"
        );
    }
    Ok(())
}

#[test]
fn a_push_is_denied_until_a_human_answers_for_that_remote() -> TestResult {
    let ws = ws()?;
    let broker = Broker::new(ws.path())?;
    let denied = broker.check("git.push", "origin", 0, &Consumed::none());
    assert_eq!(
        denied.decision(),
        Decision::Deny,
        "remote state is denied by default: {denied}"
    );

    let remote = Resource::name(Action::GitPush, "origin")?;
    let grant = Grant::session(Action::GitPush, &remote, 60_000);
    let granted = Broker::new(ws.path())?.with_grant(grant.clone());
    let released = granted.check("git.push", "origin", 1_000, &Consumed::none());
    assert_eq!(
        released.decision(),
        Decision::Allow,
        "an explicit human grant releases the default deny: {released}"
    );
    assert_eq!(released.grant().map(Grant::id), Some(grant.id()));
    assert_eq!(
        granted
            .check("git.push", "upstream", 1_000, &Consumed::none())
            .decision(),
        Decision::Deny,
        "the grant names one remote"
    );
    assert_eq!(
        granted
            .check("git.push", "origin", 61_000, &Consumed::none())
            .decision(),
        Decision::Deny,
        "and it expires"
    );

    // A written allow rule for `git.push` also releases it, and that is
    // documented rather than accidental: a rule in `permissions.toml` is a
    // human's own statement. The three human-only actions above are different
    // in kind - no file can make an agent a person.
    let written = Policy::build(
        Scope::Workspace,
        vec![Rule::exact(
            Action::GitPush,
            "origin",
            Decision::Allow,
            Scope::Workspace,
        )],
    )?;
    let by_rule = Broker::new(ws.path())?.with_policy(written);
    assert_eq!(
        by_rule
            .check("git.push", "origin", 1_000, &Consumed::none())
            .decision(),
        Decision::Allow,
        "a written allow rule is a human answer and releases the push"
    );
    assert_eq!(
        by_rule
            .check("git.push", "upstream", 1_000, &Consumed::none())
            .decision(),
        Decision::Deny,
        "the rule names one remote, like the grant does"
    );

    // A rule that denies the push outranks the grant: a human answer cannot
    // talk the broker past a prohibition somebody wrote down.
    let prohibition = Policy::build(
        Scope::Workspace,
        vec![Rule::new(
            Action::GitPush,
            Pattern::any(),
            Decision::Deny,
            Scope::Workspace,
        )],
    )?;
    let with_rule = Broker::new(ws.path())?
        .with_policy(prohibition)
        .with_grant(grant);
    let still = with_rule.check("git.push", "origin", 1_000, &Consumed::none());
    assert_eq!(
        still.decision(),
        Decision::Deny,
        "a rule's deny is not a default and a grant does not replace it: {still}"
    );
    Ok(())
}

#[test]
fn a_silent_layer_cannot_lower_a_permissive_one() -> TestResult {
    let ws = ws()?;
    // The old composition identity folded each layer's class default into the
    // meet, so a role with no rule at all voted `ask` over a workspace `allow`
    // and turned it into an ask. A silent layer contributes nothing.
    let workspace = Policy::build(
        Scope::Workspace,
        vec![Rule::new(
            Action::FsWrite,
            Pattern::any(),
            Decision::Allow,
            Scope::Workspace,
        )],
    )?;
    let request = Request::parse("fs.write", "notes.md", ws.path())?;
    assert_eq!(workspace.opinion(&request), Some(Decision::Allow));

    let silent = Policy::empty(Scope::Role);
    assert_eq!(silent.opinion(&request), None);
    let combined = Combined::new().with(workspace).with(silent);
    assert_eq!(
        combined.decide(&request),
        Decision::Allow,
        "a layer with no rules must not vote"
    );
    Ok(())
}

#[test]
fn a_relative_root_cannot_contain_the_filesystem() -> TestResult {
    // The constructor is the second route to "reads as contained while it is
    // not". `resolve_path` starts at `/`, so a relative root that is never
    // anchored resolves to `/` and every absolute path on the machine is then
    // "inside the workspace".
    for root in [".", "", "./workspace", "workspace"] {
        let error = Broker::new(root);
        assert!(
            matches!(error, Err(PermissionError::RelativeRoot { .. })),
            "`{root}` must be refused rather than resolved"
        );
    }
    // And the refusal is the one an operator can act on.
    let error = Broker::new("").err();
    let rendered = error.map_or_default(|error| error.to_string());
    assert!(rendered.contains("not absolute"), "{rendered}");

    // An absolute root that exists still works, and still refuses an escape.
    let ws = ws()?;
    let broker = Broker::new(ws.path())?;
    assert_eq!(
        broker
            .check("fs.read", "a.md", 0, &Consumed::none())
            .decision(),
        Decision::Allow
    );
    assert_eq!(
        broker
            .check("fs.read", "/etc/hosts", 0, &Consumed::none())
            .decision(),
        Decision::Deny,
        "an absolute root outside the path still refuses it"
    );

    // An absolute root that does not exist is refused too: it would have to be
    // stored as written, and a symlink could take its place afterwards.
    assert!(matches!(
        Broker::new("/automata-root-that-does-not-exist"),
        Err(PermissionError::MissingRoot { .. })
    ));

    // `PathResource::normalize` is public and can be reached without a broker,
    // so it refuses a relative root itself rather than trusting the caller.
    // This is the escape itself: with the root anchored nowhere, `/etc/hosts`
    // resolves to `etc/hosts` relative to a root of `.` and reads as contained.
    assert!(matches!(
        PathResource::normalize("a.md", Path::new(".")),
        Err(PermissionError::RelativeRoot { .. })
    ));
    assert!(
        matches!(
            PathResource::normalize("/etc/hosts", Path::new(".")),
            Err(PermissionError::RelativeRoot { .. })
        ),
        "a relative root must not make /etc/hosts read as `etc/hosts` inside it"
    );
    Ok(())
}

#[test]
fn an_allow_cannot_beat_a_deny_over_the_same_set() -> TestResult {
    // Two spellings of one set are one rule as far as specificity goes, so
    // neither dominates and the deny answers - in both declaration orders.
    //
    // `**/*` is the shape that broke the previous version: it matches every
    // resource text, so it is one set with `any`, but the relation cannot prove
    // that. The old domination test read the unproven answer negatively and
    // called `**/*` strictly narrower, so the allow won and `deny any` was
    // silently discarded. Domination now needs a *proven* disproof, so this pair
    // is a tie and the meet decides.
    //
    // `governs_same_set` is deliberately not asserted for the `**/*` pair: the
    // relation cannot prove equality there, and claiming it would be a claim the
    // code cannot back. What matters is that the pair is not ordered, which the
    // decision asserts.
    let same_sets = [
        (Pattern::any(), Pattern::glob("**")?),
        (Pattern::any(), Pattern::glob("**/*")?),
        (Pattern::any(), Pattern::glob("**/**")?),
        (Pattern::exact("a/b"), Pattern::glob("a/b")?),
    ];
    let ws = ws()?;
    for (left, right) in same_sets {
        for (first, second) in [(&left, &right), (&right, &left)] {
            let policy = Policy::build(
                Scope::Workspace,
                vec![
                    Rule::new(
                        Action::FsWrite,
                        first.clone(),
                        Decision::Deny,
                        Scope::Workspace,
                    ),
                    Rule::new(
                        Action::FsWrite,
                        second.clone(),
                        Decision::Allow,
                        Scope::Workspace,
                    ),
                ],
            )?;
            let broker = Broker::new(ws.path())?.with_policy(policy);
            let mut compared = 0;
            for resource in ["a/b", "src/main.rs", "notes.md"] {
                if !(first.matches(resource) && second.matches(resource)) {
                    continue;
                }
                compared += 1;
                let explanation = broker.check("fs.write", resource, 0, &Consumed::none());
                assert_eq!(
                    explanation.decision(),
                    Decision::Deny,
                    "deny `{}` + allow `{}` on `{resource}`: {explanation}",
                    first.as_str(),
                    second.as_str()
                );
            }
            assert!(
                compared > 0,
                "`{}` and `{}` share no resource in the sample",
                first.as_str(),
                second.as_str()
            );
        }
    }

    // `prefix "a"` and `glob "a/**"` are *not* one set: the prefix also matches
    // the bare `a`, the glob over its subtree does not. So this pair is ordered,
    // not tied, and the narrower rule answers. An earlier brief listed it among
    // the equal-set shapes; the containment rule says otherwise and the
    // difference is exactly one resource, asserted here so the choice is on the
    // record.
    let prefix = Pattern::prefix("a");
    let subtree = Pattern::glob("a/**")?;
    assert!(!prefix.governs_same_set(&subtree));
    let deny_narrow = Policy::build(
        Scope::Workspace,
        vec![
            Rule::new(
                Action::FsWrite,
                prefix.clone(),
                Decision::Allow,
                Scope::Workspace,
            ),
            Rule::new(
                Action::FsWrite,
                subtree.clone(),
                Decision::Deny,
                Scope::Workspace,
            ),
        ],
    )?;
    let broker = Broker::new(ws.path())?.with_policy(deny_narrow);
    assert_eq!(
        broker
            .check("fs.write", "a/b", 0, &Consumed::none())
            .decision(),
        Decision::Deny,
        "the narrower deny answers for everything under `a/`"
    );
    assert_eq!(
        broker
            .check("fs.write", "a", 0, &Consumed::none())
            .decision(),
        Decision::Allow,
        "the bare prefix is matched only by the wider allow"
    );

    // The other order: the narrow rule is now the allow, and it answers.
    let allow_narrow = Policy::build(
        Scope::Workspace,
        vec![
            Rule::new(Action::FsWrite, prefix, Decision::Deny, Scope::Workspace),
            Rule::new(Action::FsWrite, subtree, Decision::Allow, Scope::Workspace),
        ],
    )?;
    let broker = Broker::new(ws.path())?.with_policy(allow_narrow);
    assert_eq!(
        broker
            .check("fs.write", "a/b", 0, &Consumed::none())
            .decision(),
        Decision::Allow,
        "a narrower allow wins over a broader deny, which is what specific means"
    );
    assert_eq!(
        broker
            .check("fs.write", "a", 0, &Consumed::none())
            .decision(),
        Decision::Deny,
        "outside the narrow pattern the broad deny still answers"
    );
    Ok(())
}

#[test]
fn incomparable_patterns_meet_rather_than_ordering() -> TestResult {
    // Neither pattern contains the other: `src/**/*.gen.rs` matches generated
    // files anywhere under src, `src/a/**` matches everything under src/a. Each
    // has a resource the other does not, so the stems must not be used to order
    // them - and the deny must answer.
    let generated = Pattern::glob("src/**/*.gen.rs")?;
    let under_a = Pattern::glob("src/a/**")?;
    assert!(!generated.contains(&under_a).is_yes());
    assert!(!under_a.contains(&generated).is_yes());

    let ws = ws()?;
    for (first, second) in [(&generated, &under_a), (&under_a, &generated)] {
        let policy = Policy::build(
            Scope::Workspace,
            vec![
                Rule::new(
                    Action::FsWrite,
                    first.clone(),
                    Decision::Deny,
                    Scope::Workspace,
                ),
                Rule::new(
                    Action::FsWrite,
                    second.clone(),
                    Decision::Allow,
                    Scope::Workspace,
                ),
            ],
        )?;
        let broker = Broker::new(ws.path())?.with_policy(policy);
        let explanation = broker.check("fs.write", "src/a/x.gen.rs", 0, &Consumed::none());
        assert_eq!(
            explanation.decision(),
            Decision::Deny,
            "an incomparable pair is met, not ordered: {explanation}"
        );
        // And the explanation says neither rule dominated the other.
        assert!(
            explanation
                .winner()
                .is_some_and(|candidate| !candidate.is_dominated()),
            "{explanation}"
        );
    }
    Ok(())
}

#[test]
fn a_root_replaced_after_construction_does_not_rebind_containment() -> TestResult {
    // The root is resolved once, at construction, and every later check compares
    // against that value. Re-deriving it per call is what let a root replaced by
    // a symlink rebind containment: the resource resolved through the new link
    // while `root()` still named the old path, so a read of `/etc/passwd` was
    // allowed by a broker whose root was a directory under `/tmp`.
    let tree = TempTree::new()?;
    let root = tree.dir("workspace")?;
    let broker = Broker::new(&root)?;
    assert_eq!(broker.root(), root.as_path());
    assert_eq!(
        broker
            .check("fs.read", "notes.md", 0, &Consumed::none())
            .decision(),
        Decision::Allow,
        "the workspace is readable while it is a directory"
    );

    std::fs::remove_dir_all(&root)?;
    std::os::unix::fs::symlink("/", &root)?;

    let after = broker.check("fs.read", "etc/passwd", 0, &Consumed::none());
    assert_eq!(
        after.decision(),
        Decision::Deny,
        "the root was rebound to / after construction: {after}"
    );
    assert!(
        after
            .refusal()
            .is_some_and(|why| why.contains("path.outside_workspace")),
        "the refusal names the escape: {after}"
    );
    assert_eq!(
        broker.root(),
        root.as_path(),
        "the report still names the root the decision was made against"
    );

    // A broker cannot be built over a root that does not exist in the first
    // place, which is the other half of the same rule.
    assert!(matches!(
        Broker::new(tree.dir("gone")?.join("deeper")),
        Err(PermissionError::MissingRoot { .. })
    ));
    Ok(())
}

#[test]
fn a_request_with_the_wrong_resource_kind_is_refused() -> TestResult {
    let resource = Resource::Mcp(McpTarget::parse("knowledge/recall")?);
    let error = Request::new(Action::FsRead, resource);
    assert!(
        error.is_err(),
        "an fs.read cannot be asked about an MCP tool"
    );
    Ok(())
}
