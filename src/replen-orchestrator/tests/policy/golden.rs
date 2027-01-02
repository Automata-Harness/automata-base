//! Golden equivalence: the same board through `dispatch.py` and the executor.
//!
//! The documents are data, and a reader cannot judge data. This test builds two
//! identical fixture repositories, drives one with the commands a coordinator
//! types and the other through the shipped `board.toml`/`audit.toml`, and
//! compares the item's front matter byte for byte after every named operation.
//! A refusal is compared by its typed code and its message. Any divergence
//! fails: the engine may not become a second board implementation.
//!
//! The fixture runs outside the checkout, under the test temporary directory,
//! and every git commit carries a fixed author and date so the two repositories
//! produce the same shas from the same bytes.

use std::collections::{BTreeMap, VecDeque};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use replen_base::replen_core::WORKSPACE_MARKER;
use replen_base::replen_plan::workflow::{EdgeName, NodeId, Workflow};

use replen_base::replen_orchestrator::workflow::{
    AgentOutcome, AgentReply, AgentRequest, CommandOutcome, Effects, EvidenceClass, Executor,
    GateOutcome, Refusal, RunIdentity,
};

use crate::executor::{audit_document, board_document, load};

const ITEM_GOLD: &str = "A6.gold";
const ITEM_CANCEL: &str = "A6.cancel";
const ITEM_AUDIT: &str = "A6.audit";
const ITEM_AUDIT2: &str = "A6.audit2";
const ITEM_BLOCK: &str = "A6.block";

const DATE_BASE: &str = "2000-01-01T00:00:00 +0000";
const DATE_DEV: &str = "2000-01-02T00:00:00 +0000";
const DATE_LANE: &str = "2000-01-03T00:00:00 +0000";
const DATE_CANCEL: &str = "2000-01-04T00:00:00 +0000";
const DATE_RESOLVE: &str = "2000-01-05T00:00:00 +0000";
const DATE_MERGE: &str = "2000-01-09T00:00:00 +0000";

const REVIEWER: &str = "ses_golden";
const FINDING: &str = "the guard is one level low";
const REASON: &str = "superseded by the golden lane";
const BLOCK_REASON: &str = "the dependency is open";
const ZERO: &str = "0000000000000000000000000000000000000000";

/// One item snapshot after one named operation.
#[derive(Clone, PartialEq, Eq)]
struct Capture {
    label: String,
    command: Vec<String>,
    bytes: Vec<u8>,
    refusal: Option<(String, String)>,
}

impl std::fmt::Debug for Capture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Capture")
            .field("label", &self.label)
            .field("command", &self.command)
            .field("bytes", &String::from_utf8_lossy(&self.bytes))
            .field("refusal", &self.refusal)
            .finish()
    }
}

/// A fixture directory under the approved test root.
///
/// `replen_base::replen_testkit::TempDir` is the house helper, but this crate carries no
/// dev-dependency on it and an item may not add a manifest row for a test. The
/// directory is still under `REPLEN_TEST_TMPDIR` (the harness sets it to
/// `/tmp/opencode/a620b`), and its removal raises unless the test is already
/// unwinding, which is the rule the helper exists to hold.
struct FixtureDir {
    path: PathBuf,
}

impl FixtureDir {
    fn new(label: &str) -> Self {
        let base = std::env::var_os("REPLEN_TEST_TMPDIR")
            .map_or_else(|| PathBuf::from("/tmp/opencode"), PathBuf::from);
        if let Err(error) = fs::create_dir_all(&base) {
            panic!("cannot create {}: {error}", base.display());
        }
        let path = base.join(format!("replen-{label}-{}", std::process::id()));
        if path.exists() {
            remove(&path);
        }
        if let Err(error) = fs::create_dir(&path) {
            panic!("cannot create {}: {error}", path.display());
        }
        Self { path }
    }
}

impl std::ops::Deref for FixtureDir {
    type Target = Path;

    fn deref(&self) -> &Self::Target {
        &self.path
    }
}

impl Drop for FixtureDir {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.path) {
            if std::thread::panicking() {
                eprintln!(
                    "golden: left the fixture at {} behind: {error}",
                    self.path.display()
                );
            } else {
                panic!(
                    "cannot remove the fixture at {}: {error}",
                    self.path.display()
                );
            }
        }
    }
}

/// The fixture repository and the commands a test needs to move it.
struct Fixture {
    dir: FixtureDir,
}

impl Fixture {
    fn build(label: &str) -> Self {
        let fixture = Self {
            dir: FixtureDir::new(label),
        };
        fixture.write_fixture();
        fixture.init_git();
        fixture
    }

    fn root(&self) -> &Path {
        &self.dir
    }

    fn coord(&self) -> PathBuf {
        self.root()
            .join(WORKSPACE_MARKER)
            .join("worktrees")
            .join("coord")
    }

    fn lane(&self, item: &str) -> PathBuf {
        self.root()
            .join(WORKSPACE_MARKER)
            .join("worktrees")
            .join(item)
    }

    fn item(&self, item: &str) -> PathBuf {
        self.coord()
            .join(WORKSPACE_MARKER)
            .join("todo")
            .join(format!("{item}.md"))
    }

    fn bytes(&self, item: &str) -> Vec<u8> {
        match fs::read(self.item(item)) {
            Ok(bytes) => bytes,
            Err(error) => panic!("cannot read {}: {error}", self.item(item).display()),
        }
    }

    fn write_fixture(&self) {
        let root = self.root();
        write(
            &root.join("scripts/coord/dispatch.py"),
            include_str!("../fixtures/coord/dispatch.py"),
        );
        // `dispatch.py` imports `workspace`, the one runtime resolver, and
        // `brief.py` imports `dispatch`; the fixture runs them from this
        // directory, so the module must sit beside them.
        write(
            &root.join("scripts/coord/workspace.py"),
            include_str!("../fixtures/coord/workspace.py"),
        );
        write(
            &root.join("scripts/coord/brief.py"),
            include_str!("../fixtures/coord/brief.py"),
        );
        write(
            &root.join("scripts/coord/evidence.py"),
            include_str!("../fixtures/coord/evidence.py"),
        );
        // The message checker is part of the repository the coordinator runs
        // in, not a test-only extra: `dispatch.py` commits a transition's row
        // only when the tree carries it, and a fixture without it silently
        // takes the skip branch. Copy it here so the golden's transitions are
        // commits whose messages a gate judged, as the real board's are.
        let checker = root.join("scripts/check-commit-msg");
        write(&checker, include_str!("../fixtures/check-commit-msg"));
        make_executable(&checker);
        let gate = root.join("scripts/gates/offline.sh");
        write(&gate, "#!/bin/sh\nexit 0\n");
        make_executable(&gate);
        write(
            &root
                .join(WORKSPACE_MARKER)
                .join("workflows")
                .join("board.toml"),
            &board_document(),
        );
        write(
            &root
                .join(WORKSPACE_MARKER)
                .join("workflows")
                .join("audit.toml"),
            &audit_document(),
        );
        write(&root.join("src/base.txt"), "base\n");
        write(
            &root.join(WORKSPACE_MARKER).join("todo").join("A6.gold.md"),
            &item(ITEM_GOLD, "implement"),
        );
        write(
            &root
                .join(WORKSPACE_MARKER)
                .join("todo")
                .join("A6.cancel.md"),
            &item(ITEM_CANCEL, "implement"),
        );
        write(
            &root.join(WORKSPACE_MARKER).join("todo").join("A6.audit.md"),
            &item(ITEM_AUDIT, "audit"),
        );
        write(
            &root
                .join(WORKSPACE_MARKER)
                .join("todo")
                .join("A6.audit2.md"),
            &item(ITEM_AUDIT2, "audit"),
        );
        write(
            &root.join(WORKSPACE_MARKER).join("todo").join("A6.block.md"),
            &item(ITEM_BLOCK, "implement"),
        );
    }

    fn init_git(&self) {
        let root = self.root();
        self.git(root, &["init", "-q", "-b", "main"], DATE_BASE);
        self.git(root, &["add", "-A"], DATE_BASE);
        self.git(
            root,
            &["commit", "-q", "-m", "chore(fixture): the golden tree"],
            DATE_BASE,
        );
        self.git(root, &["branch", "replen/dev"], DATE_BASE);
        let output = Command::new("git")
            .args([
                "-c",
                "user.name=fluffy-den",
                "-c",
                "user.email=louisquentin.pa.noe@gmail.com",
                "-c",
                "commit.gpgsign=false",
                "worktree",
                "add",
                "-q",
            ])
            .arg(self.coord())
            .arg("replen/dev")
            .current_dir(root)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("HOME", root)
            .output();
        let output = match output {
            Ok(output) => output,
            Err(error) => panic!("cannot run git worktree add: {error}"),
        };
        assert!(
            output.status.success(),
            "git worktree add failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn git(&self, cwd: &Path, args: &[&str], date: &str) -> String {
        let output = Command::new("git")
            .args([
                "-c",
                "user.name=fluffy-den",
                "-c",
                "user.email=louisquentin.pa.noe@gmail.com",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .current_dir(cwd)
            .env("GIT_AUTHOR_NAME", "fluffy-den")
            .env("GIT_AUTHOR_EMAIL", "louisquentin.pa.noe@gmail.com")
            .env("GIT_COMMITTER_NAME", "fluffy-den")
            .env("GIT_COMMITTER_EMAIL", "louisquentin.pa.noe@gmail.com")
            .env("GIT_AUTHOR_DATE", date)
            .env("GIT_COMMITTER_DATE", date)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("HOME", self.root())
            .output();
        let output = match output {
            Ok(output) => output,
            Err(error) => panic!("cannot run git {args:?}: {error}"),
        };
        assert!(
            output.status.success(),
            "git {args:?} exited {}: {}",
            output.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    /// Commit one file in one worktree and return the new sha.
    fn commit(&self, cwd: &Path, path: &str, content: &str, message: &str, date: &str) -> String {
        write(&cwd.join(path), content);
        self.git(cwd, &["add", path], date);
        self.git(cwd, &["commit", "-q", "-m", message], date);
        self.git(cwd, &["rev-parse", "HEAD"], date)
    }

    fn head(&self, cwd: &Path) -> String {
        self.git(cwd, &["rev-parse", "HEAD"], DATE_LANE)
    }

    /// Assert that one transition's row is committed and HEAD is its commit.
    ///
    /// The two checks are one fact from both sides: `status` proves the
    /// transition's write is not still sitting in the worktree, and `log`
    /// names the commit that carried it. A fixture without
    /// `scripts/check-commit-msg` writes the row and skips the commit, which
    /// fails `status` first and names the file.
    fn assert_transition_committed(&self, item: &str, subject: &str) {
        let relative = format!("{WORKSPACE_MARKER}/todo/{item}.md");
        let status = self.git(
            &self.coord(),
            &["status", "--porcelain", "--", &relative],
            DATE_LANE,
        );
        assert!(
            status.is_empty(),
            "the transition wrote an uncommitted row: {status}"
        );
        let head = self.git(&self.coord(), &["log", "-1", "--format=%s"], DATE_LANE);
        assert_eq!(head, subject, "HEAD is not the transition's commit");
    }

    /// Add one front-matter field, keeping the file's shape.
    fn add_field(&self, item: &str, key: &str, value: &str) {
        let path = self.item(item);
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) => panic!("cannot read {}: {error}", path.display()),
        };
        let mut out = String::new();
        let mut seen = 0;
        for line in text.lines() {
            if line.trim() == "---" {
                seen += 1;
                if seen == 2 {
                    out.push_str(key);
                    out.push_str(": ");
                    out.push_str(value);
                    out.push('\n');
                }
            }
            out.push_str(line);
            out.push('\n');
        }
        write(&path, &out);
    }

    /// Build a resolution commit on the reviewed lane commit, in a scratch
    /// worktree. The resolved bytes are neither parent's, which is what
    /// `dispatch.py merge` calls a real merge.
    fn resolve(&self, item: &str, path: &str, content: &str) -> String {
        let branch = format!("replen/dev-{item}");
        let lane = self.git(self.root(), &["rev-parse", &branch], DATE_RESOLVE);
        let scratch = self
            .root()
            .join(WORKSPACE_MARKER)
            .join("worktrees")
            .join(format!("resolve-{item}"));
        if scratch.exists() {
            remove(&scratch);
        }
        let scratch_text = scratch.to_string_lossy().into_owned();
        self.git(
            self.root(),
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                &format!("replen/resolve-{item}"),
                &scratch_text,
                &lane,
            ],
            DATE_RESOLVE,
        );
        let merged = Command::new("git")
            .args([
                "-c",
                "user.name=fluffy-den",
                "-c",
                "user.email=louisquentin.pa.noe@gmail.com",
                "-c",
                "commit.gpgsign=false",
                "merge",
                "--no-commit",
                "replen/dev",
            ])
            .current_dir(&scratch)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("HOME", self.root())
            .output();
        let merged = match merged {
            Ok(output) => output,
            Err(error) => panic!("cannot run the resolution merge: {error}"),
        };
        assert!(
            !merged.status.success(),
            "the fixture conflict did not conflict"
        );
        write(&scratch.join(path), content);
        self.git(&scratch, &["add", path], DATE_RESOLVE);
        self.git(
            &scratch,
            &[
                "commit",
                "-q",
                "-m",
                "fix(gold): resolve the landing conflict",
            ],
            DATE_RESOLVE,
        );
        self.git(&scratch, &["rev-parse", "HEAD"], DATE_RESOLVE)
    }

    fn dispatch(&self, args: &[&str]) -> std::process::Output {
        let output = Command::new("python3")
            .arg(self.root().join("scripts/coord/dispatch.py"))
            .args(args)
            .current_dir(self.coord())
            .env("GIT_AUTHOR_NAME", "fluffy-den")
            .env("GIT_AUTHOR_EMAIL", "louisquentin.pa.noe@gmail.com")
            .env("GIT_COMMITTER_NAME", "fluffy-den")
            .env("GIT_COMMITTER_EMAIL", "louisquentin.pa.noe@gmail.com")
            .env("GIT_AUTHOR_DATE", DATE_MERGE)
            .env("GIT_COMMITTER_DATE", DATE_MERGE)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("HOME", self.root())
            .output();
        match output {
            Ok(output) => output,
            Err(error) => panic!("cannot run dispatch.py {args:?}: {error}"),
        }
    }

    fn brief(&self, args: &[&str]) -> std::process::Output {
        let output = Command::new("python3")
            .arg(self.root().join("scripts/coord/brief.py"))
            .args(args)
            .current_dir(self.coord())
            .output();
        match output {
            Ok(output) => output,
            Err(error) => panic!("cannot run brief.py: {error}"),
        }
    }
}

fn write(path: &Path, text: &str) {
    if let Some(parent) = path.parent()
        && let Err(error) = fs::create_dir_all(parent)
    {
        panic!("cannot create {}: {error}", parent.display());
    }
    if let Err(error) = fs::write(path, text) {
        panic!("cannot write {}: {error}", path.display());
    }
}

fn remove(path: &Path) {
    if let Err(error) = fs::remove_dir_all(path) {
        panic!("cannot remove {}: {error}", path.display());
    }
}

fn make_executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let mut permissions = match fs::metadata(path) {
        Ok(metadata) => metadata.permissions(),
        Err(error) => panic!("cannot stat {}: {error}", path.display()),
    };
    permissions.set_mode(0o755);
    if let Err(error) = fs::set_permissions(path, permissions) {
        panic!("cannot chmod {}: {error}", path.display());
    }
}

fn item(id: &str, kind: &str) -> String {
    format!(
        "---\n\
         id: {id}\n\
         title: the golden {kind}\n\
         milestone: M6\n\
         size: S\n\
         effort: high\n\
         kind: {kind}\n\
         state: open\n\
         deps: []\n\
         scope: [\"src/**\"]\n\
         exclusive: []\n\
         manifests: none\n\
         skills: []\n\
         evidence:\n\
         \x20 - cmd: true\n\
         ---\n\
         \n\
         The golden fixture item.\n"
    )
}

/// The typed refusal `dispatch.py` printed, if any.
fn refusal(stderr: &str) -> Option<(String, String)> {
    let line = stderr.lines().next()?;
    let (code, message) = line.split_once(": ")?;
    if code.is_empty()
        || !code
            .chars()
            .all(|character| character.is_ascii_uppercase() || character == '_')
    {
        return None;
    }
    Some((code.to_owned(), message.to_owned()))
}

/// The one label both paths give one operation.
fn label(args: &[String], exit: Option<i32>, stderr: &str) -> String {
    let verb = args.get(1).map_or("", String::as_str);
    let id = args.get(2).map_or("", String::as_str);
    let refused = exit != Some(0);
    match verb {
        "review" if args.iter().any(|word| word == "--commit") => {
            format!("review-resolution:{id}")
        }
        "merge"
            if refused
                && refusal(stderr).is_some_and(|(code, _)| code == "BOARD_MERGE_CONFLICT") =>
        {
            format!("merge-conflict:{id}")
        }
        "" => format!("unknown:{id}"),
        other if refused => format!("{other}-refused:{id}"),
        other => format!("{other}:{id}"),
    }
}

fn capture(
    fixture: &Fixture,
    argv: &[String],
    output: &std::process::Output,
    captures: &mut Vec<Capture>,
) {
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let id = argv.get(2).map_or("", String::as_str);
    captures.push(Capture {
        label: label(argv, output.status.code(), &stderr),
        command: argv.to_vec(),
        bytes: fixture.bytes(id),
        refusal: if output.status.success() {
            None
        } else {
            refusal(&stderr)
        },
    });
}

/// The coordinator's own path: `dispatch.py` and git, capturing after each verb.
struct Direct<'a> {
    fixture: &'a Fixture,
    captures: Vec<Capture>,
}

impl Direct<'_> {
    /// Run one `dispatch.py` verb and record what it did to the item.
    fn run(&mut self, verbs: &[&str]) {
        let output = self.fixture.dispatch(verbs);
        let argv: Vec<String> = std::iter::once("dispatch.py".to_owned())
            .chain(verbs.iter().map(ToString::to_string))
            .collect();
        capture(self.fixture, &argv, &output, &mut self.captures);
    }
}

/// Drive the fixture the way a coordinator does: dispatch.py and git only.
///
/// The phases are the ones the golden's artifact names, in the order the board
/// takes them; `direct_gold` returns the `replen/dev` commit the audit items report.
fn direct(fixture: &Fixture) -> Vec<Capture> {
    let mut direct = Direct {
        fixture,
        captures: Vec::new(),
    };
    let dev = direct_gold(&mut direct);
    direct_cancel(&mut direct);
    direct_audit(&mut direct, &dev);
    direct_block(&mut direct);
    direct_audit2(&mut direct, &dev);
    direct.run(&["start", ITEM_GOLD]);
    direct.run(&["report", ITEM_AUDIT, "--commit", &dev]);
    direct.captures
}

/// The gold lane: start, report, review, the conflicted merge, the resolver, the
/// reviewed resolution, the merge and the reopen.
fn direct_gold(direct: &mut Direct<'_>) -> String {
    let fixture = direct.fixture;
    direct.run(&["start", ITEM_GOLD]);
    fixture.brief(&[ITEM_GOLD]);
    let dev = fixture.commit(
        &fixture.coord(),
        "src/base.txt",
        "main\n",
        "feat(gold): advance replen/dev",
        DATE_DEV,
    );
    let lane = fixture.commit(
        &fixture.lane(ITEM_GOLD),
        "src/base.txt",
        "lane\n",
        "feat(gold): make the lane change",
        DATE_LANE,
    );
    direct.run(&["report", ITEM_GOLD, "--commit", &lane]);
    // The fixture carries `scripts/check-commit-msg`, so the report commits
    // its row. Without the checker the row is written and the commit skipped,
    // and this assertion is what goes red - not the front-matter comparison,
    // where the landing is normalized away as a host fact.
    fixture.assert_transition_committed(
        ITEM_GOLD,
        &format!("chore(board): report {ITEM_GOLD} at {}", &lane[..8]),
    );
    direct.run(&[
        "review",
        ITEM_GOLD,
        "--verdict",
        "pass",
        "--reviewer",
        REVIEWER,
        "--findings",
        "",
    ]);
    direct.run(&["merge", ITEM_GOLD]);
    fixture.brief(&[ITEM_GOLD, "--role", "resolver"]);
    let resolution = fixture.resolve(ITEM_GOLD, "src/base.txt", "lane\nmain\n");
    direct.run(&[
        "review",
        ITEM_GOLD,
        "--verdict",
        "pass",
        "--reviewer",
        REVIEWER,
        "--commit",
        &resolution,
        "--findings",
        "",
    ]);
    direct.run(&["merge", ITEM_GOLD]);
    direct.run(&[
        "reopen",
        ITEM_GOLD,
        "--findings",
        FINDING,
        "--reviewer",
        REVIEWER,
    ]);
    dev
}

/// The cancelled lane: start, report, a failing review, the reopen and the
/// cancelled close.
fn direct_cancel(direct: &mut Direct<'_>) {
    let fixture = direct.fixture;
    direct.run(&["start", ITEM_CANCEL]);
    fixture.brief(&[ITEM_CANCEL]);
    let cancel = fixture.commit(
        &fixture.lane(ITEM_CANCEL),
        "src/cancel.txt",
        "cancel\n",
        "feat(cancel): make the lane change",
        DATE_CANCEL,
    );
    direct.run(&["report", ITEM_CANCEL, "--commit", &cancel]);
    direct.run(&[
        "review",
        ITEM_CANCEL,
        "--verdict",
        "fail",
        "--reviewer",
        REVIEWER,
        "--findings",
        FINDING,
    ]);
    direct.run(&[
        "reopen",
        ITEM_CANCEL,
        "--findings",
        FINDING,
        "--reviewer",
        REVIEWER,
    ]);
    direct.run(&[
        "close",
        ITEM_CANCEL,
        "--outcome",
        "cancelled",
        "--reason",
        REASON,
    ]);
}

/// The audit item: a done close before the verdict is refused, then report,
/// pass and close done.
fn direct_audit(direct: &mut Direct<'_>, dev: &str) {
    direct.run(&["close", ITEM_AUDIT, "--outcome", "done"]);
    direct.run(&["report", ITEM_AUDIT, "--commit", dev]);
    direct.run(&[
        "review",
        ITEM_AUDIT,
        "--verdict",
        "pass",
        "--reviewer",
        REVIEWER,
        "--findings",
        "",
    ]);
    direct.run(&["close", ITEM_AUDIT, "--outcome", "done"]);
}

/// A blocked report: the failed commit sends the implementer to `block`, which
/// records the obstacle with `--blocked`.
fn direct_block(direct: &mut Direct<'_>) {
    direct.run(&["start", ITEM_BLOCK]);
    direct
        .fixture
        .add_field(ITEM_BLOCK, "blocked_by", BLOCK_REASON);
    direct.run(&["report", ITEM_BLOCK, "--commit", ZERO]);
    direct.run(&["report", ITEM_BLOCK, "--blocked", BLOCK_REASON]);
}

/// The audit's failing review returns to open, then the cancelled close.
fn direct_audit2(direct: &mut Direct<'_>, dev: &str) {
    direct.run(&["report", ITEM_AUDIT2, "--commit", dev]);
    direct.run(&[
        "review",
        ITEM_AUDIT2,
        "--verdict",
        "fail",
        "--reviewer",
        REVIEWER,
        "--findings",
        FINDING,
    ]);
    direct.run(&[
        "close",
        ITEM_AUDIT2,
        "--outcome",
        "cancelled",
        "--reason",
        REASON,
    ]);
}

// ------------------------------------------------------------------ the host

#[derive(Clone)]
enum AgentStep {
    Lane {
        item: &'static str,
        path: &'static str,
        content: &'static str,
        message: &'static str,
        date: &'static str,
        dev: Option<(&'static str, &'static str, &'static str, &'static str)>,
    },
    Head {
        item: &'static str,
    },
    Bogus {
        value: &'static str,
    },
    Resolver {
        item: &'static str,
        path: &'static str,
        content: &'static str,
    },
    Reviewer {
        verdict: &'static str,
        findings: &'static str,
    },
}

struct Host {
    fixture: Fixture,
    item: Option<String>,
    agents: VecDeque<AgentStep>,
    answers: VecDeque<String>,
    captures: Vec<Capture>,
    agent_calls: usize,
    gate_calls: usize,
    /// The commit the gold lane advanced `replen/dev` with. The audit items report
    /// it, and the direct path names the same commit; `replen/dev^` is not it once
    /// the transitions themselves commit.
    landing: Option<String>,
}

impl Host {
    const fn new(fixture: Fixture) -> Self {
        Self {
            fixture,
            item: None,
            agents: VecDeque::new(),
            answers: VecDeque::new(),
            captures: Vec::new(),
            agent_calls: 0,
            gate_calls: 0,
            landing: None,
        }
    }

    fn capture(&mut self, argv: &[String], output: &std::process::Output) {
        capture(&self.fixture, argv, output, &mut self.captures);
    }

    fn run_command(&mut self, argv: &[String]) -> std::process::Output {
        let program = argv.first().map_or("", String::as_str);
        if program.ends_with("brief.py") {
            let passed: Vec<&str> = argv.iter().map(String::as_str).skip(1).collect();
            return self.fixture.brief(&passed);
        }
        let passed: Vec<&str> = argv.iter().map(String::as_str).skip(1).collect();
        let output = self.fixture.dispatch(&passed);
        let verb = argv.get(1).map_or("", String::as_str);
        if matches!(
            verb,
            "start" | "report" | "review" | "merge" | "close" | "reopen"
        ) {
            self.capture(argv, &output);
        }
        output
    }
}

fn read_facts(path: &Path) -> BTreeMap<String, String> {
    let Ok(text) = fs::read_to_string(path) else {
        return BTreeMap::new();
    };
    let mut facts = BTreeMap::new();
    let mut inside = false;
    for line in text.lines() {
        if line.trim() == "---" {
            if inside {
                break;
            }
            inside = true;
            continue;
        }
        if !inside || line.is_empty() || line.starts_with(' ') || line.starts_with('-') {
            continue;
        }
        if let Some((key, value)) = line.split_once(": ") {
            facts.insert(
                key.trim().to_owned(),
                value.trim().trim_matches('"').to_owned(),
            );
        }
    }
    facts
}

impl Effects for Host {
    fn command(&mut self, argv: &[String]) -> Result<CommandOutcome, Refusal> {
        let output = self.run_command(argv);
        Ok(CommandOutcome {
            exit_code: output.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            timed_out: false,
        })
    }

    fn gate(&mut self, argv: &[String]) -> Result<GateOutcome, Refusal> {
        self.gate_calls += 1;
        let output = Command::new(&argv[0])
            .args(&argv[1..])
            .current_dir(self.fixture.coord())
            .output();
        let output = match output {
            Ok(output) => output,
            Err(error) => {
                return Err(Refusal::new(
                    "TEST_GATE",
                    format!("cannot run the gate: {error}"),
                ));
            }
        };
        Ok(GateOutcome {
            class: if output.status.success() {
                EvidenceClass::Pass
            } else {
                EvidenceClass::Fail
            },
            output: String::from_utf8_lossy(&output.stdout).into_owned(),
            timed_out: false,
        })
    }

    fn agent(&mut self, request: &AgentRequest) -> Result<AgentOutcome, Refusal> {
        self.agent_calls += 1;
        let Some(step) = self.agents.pop_front() else {
            return Err(Refusal::new(
                "TEST_NO_AGENT",
                format!("no agent step was scripted for `{}`", request.role),
            ));
        };
        match step {
            AgentStep::Lane {
                item,
                path,
                content,
                message,
                date,
                dev,
            } => {
                if request.role != "implementer" {
                    return Err(Refusal::new(
                        "TEST_WRONG_ROLE",
                        format!("the lane step got role `{}`", request.role),
                    ));
                }
                if let Some((dev_path, dev_content, dev_message, dev_date)) = dev {
                    let landing = self.fixture.commit(
                        &self.fixture.coord(),
                        dev_path,
                        dev_content,
                        dev_message,
                        dev_date,
                    );
                    self.landing = Some(landing);
                }
                let commit =
                    self.fixture
                        .commit(&self.fixture.lane(item), path, content, message, date);
                Ok(AgentOutcome::Produced(AgentReply {
                    value: commit.clone(),
                    verdict: None,
                    values: BTreeMap::from([("commit".to_owned(), commit)]),
                }))
            }
            AgentStep::Head { item } => {
                if request.role != "implementer" {
                    return Err(Refusal::new(
                        "TEST_WRONG_ROLE",
                        format!("the head step got role `{}`", request.role),
                    ));
                }
                let commit = self.fixture.head(&self.fixture.lane(item));
                Ok(AgentOutcome::Produced(AgentReply {
                    value: commit.clone(),
                    verdict: None,
                    values: BTreeMap::from([("commit".to_owned(), commit)]),
                }))
            }
            AgentStep::Bogus { value } => {
                if request.role != "implementer" {
                    return Err(Refusal::new(
                        "TEST_WRONG_ROLE",
                        format!("the bogus step got role `{}`", request.role),
                    ));
                }
                Ok(AgentOutcome::Produced(AgentReply {
                    value: value.to_owned(),
                    verdict: None,
                    values: BTreeMap::from([("commit".to_owned(), value.to_owned())]),
                }))
            }
            AgentStep::Resolver {
                item,
                path,
                content,
            } => {
                if request.role != "implementer" {
                    return Err(Refusal::new(
                        "TEST_WRONG_ROLE",
                        format!("the resolver step got role `{}`", request.role),
                    ));
                }
                let resolution = self.fixture.resolve(item, path, content);
                Ok(AgentOutcome::Produced(AgentReply {
                    value: resolution.clone(),
                    verdict: None,
                    values: BTreeMap::from([("resolution".to_owned(), resolution)]),
                }))
            }
            AgentStep::Reviewer { verdict, findings } => {
                if request.role != "implementer" {
                    return Err(Refusal::new(
                        "TEST_WRONG_ROLE",
                        format!("the reviewer step got role `{}`", request.role),
                    ));
                }
                Ok(AgentOutcome::Produced(AgentReply {
                    value: verdict.to_owned(),
                    verdict: Some(verdict.to_owned()),
                    values: BTreeMap::from([("findings".to_owned(), findings.to_owned())]),
                }))
            }
        }
    }

    fn human(
        &mut self,
        _prompt: &str,
        answers: &[replen_base::replen_plan::workflow::Answer],
    ) -> Result<String, Refusal> {
        let Some(answer) = self.answers.pop_front() else {
            return Err(Refusal::new(
                "TEST_NO_ANSWER",
                "no human answer was scripted",
            ));
        };
        if answers.iter().any(|allowed| allowed.as_str() == answer) {
            Ok(answer)
        } else {
            Err(Refusal::new(
                "TEST_WRONG_ANSWER",
                format!("`{answer}` is outside the closed set"),
            ))
        }
    }

    fn facts(&mut self) -> BTreeMap<String, String> {
        match &self.item {
            Some(item) => read_facts(&self.fixture.item(item)),
            None => BTreeMap::new(),
        }
    }
}

fn identity(
    name: &str,
    sealed: replen_base::replen_orchestrator::workflow::SealStatus,
) -> RunIdentity {
    RunIdentity::new(name, "0123456789abcdef", sealed)
}

fn inputs(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect()
}

fn node(text: &str) -> NodeId {
    match NodeId::parse(text) {
        Ok(node) => node,
        Err(error) => panic!("`{text}` must be a node: {error}"),
    }
}

/// Run one node on the board, expecting either a clean transition or a refusal.
fn one_step(
    workflow: &Workflow,
    host: &mut Host,
    item: &str,
    entry: &str,
    values: &[(&str, &str)],
    trigger: Option<EdgeName>,
) -> Result<(), String> {
    host.item = Some(item.to_owned());
    let mut executor = Executor::start_at(
        workflow,
        identity(
            workflow.name.as_str(),
            replen_base::replen_orchestrator::workflow::SealStatus::Sealed,
        ),
        inputs(values),
        node(entry),
        host,
    );
    if let Some(trigger) = trigger {
        executor.trigger(trigger);
    }
    match executor.step() {
        Ok(_) => Ok(()),
        Err(error) => Err(error.code().to_owned()),
    }
}

fn run_to_end(workflow: &Workflow, host: &mut Host, item: &str, values: &[(&str, &str)]) {
    host.item = Some(item.to_owned());
    let root = host.fixture.root().to_path_buf();
    let mut executor = Executor::new(
        workflow,
        identity(
            workflow.name.as_str(),
            replen_base::replen_orchestrator::workflow::SealStatus::Sealed,
        ),
        inputs(values),
        host,
    );
    loop {
        if executor.current().is_none() {
            break;
        }
        match executor.step() {
            Ok(_) => {}
            Err(error) => {
                let path = root
                    .join(WORKSPACE_MARKER)
                    .join("worktrees/coord")
                    .join(WORKSPACE_MARKER)
                    .join("todo")
                    .join(format!("{item}.md"));
                let text = fs::read_to_string(&path).unwrap_or_else(|why| format!("<{why}>"));
                panic!("the {item} run stopped: {error}\n{text}");
            }
        }
    }
}

/// Drive a fresh fixture through the shipped board and audit.
///
/// The phases are the ones the golden's artifact names, in the order the board
/// takes them; `executed_audit` returns the `replen/dev` commit the audit items
/// report.
fn executed() -> Vec<Capture> {
    let fixture = Fixture::build("golden-executor");
    let mut host = Host::new(fixture);
    let board = load(&board_document());
    let audit = load(&audit_document());

    executed_gold(&board, &mut host);
    executed_cancel(&board, &mut host);
    let dev = host
        .landing
        .take()
        .unwrap_or_else(|| panic!("the gold lane records the replen/dev commit it advanced"));
    executed_audit(&audit, &mut host, &dev);
    executed_block(&board, &mut host);
    executed_audit2(&audit, &mut host, &dev);
    executed_tail(&board, &audit, &mut host, &dev);
    host.captures
}

/// The gold lane: start, the brief and the implementer's commit, report, review,
/// the conflicted landing, the resolver, the reviewed resolution, the merge and
/// the reopen.
fn executed_gold(board: &Workflow, host: &mut Host) {
    host.answers.push_back("start".to_owned());
    host.agents.push_back(AgentStep::Lane {
        item: ITEM_GOLD,
        path: "src/base.txt",
        content: "lane\n",
        message: "feat(gold): make the lane change",
        date: DATE_LANE,
        dev: Some((
            "src/base.txt",
            "main\n",
            "feat(gold): advance replen/dev",
            DATE_DEV,
        )),
    });
    host.agents.push_back(AgentStep::Reviewer {
        verdict: "pass",
        findings: "",
    });
    host.agents.push_back(AgentStep::Resolver {
        item: ITEM_GOLD,
        path: "src/base.txt",
        content: "lane\nmain\n",
    });
    host.agents.push_back(AgentStep::Reviewer {
        verdict: "pass",
        findings: "",
    });
    run_to_end(
        board,
        host,
        ITEM_GOLD,
        &[("id", ITEM_GOLD), ("reviewer", REVIEWER), ("findings", "")],
    );

    // The reopen is an external finding against the done item: the run resumes
    // at `closed` with a refusal trigger.
    match one_step(
        board,
        host,
        ITEM_GOLD,
        "closed",
        &[
            ("id", ITEM_GOLD),
            ("findings", FINDING),
            ("reviewer", REVIEWER),
        ],
        Some(EdgeName::OnRefusal),
    ) {
        Ok(()) => {}
        Err(code) => panic!("the reopen trigger failed with {code}"),
    }
    match one_step(
        board,
        host,
        ITEM_GOLD,
        "reopen",
        &[
            ("id", ITEM_GOLD),
            ("findings", FINDING),
            ("reviewer", REVIEWER),
        ],
        None,
    ) {
        Ok(()) => {}
        Err(code) => panic!("the reopen failed with {code}"),
    }
}

/// The cancelled lane: start, the lane commit, the report, a failing review, the
/// refusals the board's own states produce, and the close.
fn executed_cancel(board: &Workflow, host: &mut Host) {
    if let Err(code) = one_step(
        board,
        host,
        ITEM_CANCEL,
        "start",
        &[("id", ITEM_CANCEL)],
        None,
    ) {
        panic!("the cancel start failed with {code}");
    }
    host.fixture.commit(
        &host.fixture.lane(ITEM_CANCEL),
        "src/cancel.txt",
        "cancel\n",
        "feat(cancel): make the lane change",
        DATE_CANCEL,
    );
    host.agents.push_back(AgentStep::Head { item: ITEM_CANCEL });
    if let Err(code) = one_step(
        board,
        host,
        ITEM_CANCEL,
        "implement",
        &[
            ("id", ITEM_CANCEL),
            ("reviewer", REVIEWER),
            ("findings", FINDING),
            ("reason", REASON),
        ],
        None,
    ) {
        panic!("the cancel implement failed with {code}");
    }
    host.agents.push_back(AgentStep::Reviewer {
        verdict: "fail",
        findings: FINDING,
    });
    if let Err(code) = one_step(
        board,
        host,
        ITEM_CANCEL,
        "review",
        &[
            ("id", ITEM_CANCEL),
            ("reviewer", REVIEWER),
            ("findings", FINDING),
        ],
        None,
    ) {
        panic!("the cancel review failed with {code}");
    }
    match one_step(
        board,
        host,
        ITEM_CANCEL,
        "reopen",
        &[
            ("id", ITEM_CANCEL),
            ("findings", FINDING),
            ("reviewer", REVIEWER),
        ],
        None,
    ) {
        Ok(()) => panic!("reopening an in-progress item must be refused"),
        Err(code) => assert_eq!(code, "BOARD_NOT_CLOSED"),
    }
    host.answers.push_back("cancelled".to_owned());
    if let Err(code) = one_step(
        board,
        host,
        ITEM_CANCEL,
        "close",
        &[
            ("id", ITEM_CANCEL),
            ("outcome", "cancelled"),
            ("reason", REASON),
        ],
        None,
    ) {
        panic!("the cancel close failed with {code}");
    }
}

/// The audit item: a done close before the verdict is refused, then report, pass
/// and close done. `dev` is the commit the gold lane advanced `replen/dev` with,
/// which the report names.
fn executed_audit(audit: &Workflow, host: &mut Host, dev: &str) {
    match one_step(
        audit,
        host,
        ITEM_AUDIT,
        "close_done",
        &[("id", ITEM_AUDIT)],
        None,
    ) {
        Ok(()) => panic!("a done close without a verdict must be refused"),
        Err(code) => assert_eq!(code, "BOARD_OUTCOME_DONE_NEEDS_VERDICT"),
    }
    host.answers.push_back("report".to_owned());
    host.agents.push_back(AgentStep::Reviewer {
        verdict: "pass",
        findings: "",
    });
    run_to_end(
        audit,
        host,
        ITEM_AUDIT,
        &[
            ("id", ITEM_AUDIT),
            ("commit", dev),
            ("reviewer", REVIEWER),
            ("findings", ""),
        ],
    );
}

/// A blocked report: the implement node's report fails, its error edge names the
/// blocked field, and `block` records the obstacle.
fn executed_block(board: &Workflow, host: &mut Host) {
    if let Err(code) = one_step(
        board,
        host,
        ITEM_BLOCK,
        "start",
        &[("id", ITEM_BLOCK)],
        None,
    ) {
        panic!("the block start failed with {code}");
    }
    host.fixture
        .add_field(ITEM_BLOCK, "blocked_by", BLOCK_REASON);
    host.agents.push_back(AgentStep::Bogus { value: ZERO });
    if let Err(code) = one_step(
        board,
        host,
        ITEM_BLOCK,
        "implement",
        &[
            ("id", ITEM_BLOCK),
            ("reviewer", REVIEWER),
            ("findings", ""),
            ("reason", BLOCK_REASON),
        ],
        None,
    ) {
        panic!("the blocked implement should reach `block`: {code}");
    }
    if let Err(code) = one_step(
        board,
        host,
        ITEM_BLOCK,
        "block",
        &[("id", ITEM_BLOCK), ("reason", BLOCK_REASON)],
        None,
    ) {
        panic!("the block record failed with {code}");
    }
}

/// The audit's failing review returns to open, then the cancelled close.
fn executed_audit2(audit: &Workflow, host: &mut Host, dev: &str) {
    host.answers.push_back("report".to_owned());
    host.agents.push_back(AgentStep::Reviewer {
        verdict: "fail",
        findings: FINDING,
    });
    host.item = Some(ITEM_AUDIT2.to_owned());
    {
        let mut executor = Executor::start_at(
            audit,
            identity(
                "audit",
                replen_base::replen_orchestrator::workflow::SealStatus::Sealed,
            ),
            inputs(&[
                ("id", ITEM_AUDIT2),
                ("commit", dev),
                ("reviewer", REVIEWER),
                ("findings", FINDING),
            ]),
            node("open"),
            host,
        );
        for _ in 0..3 {
            if executor.current().is_none() {
                break;
            }
            match executor.step() {
                Ok(_) => {}
                Err(error) => panic!("the failing audit stopped: {error}"),
            }
        }
    }
    host.answers.push_back("cancelled".to_owned());
    if let Err(code) = one_step(
        audit,
        host,
        ITEM_AUDIT2,
        "close",
        &[
            ("id", ITEM_AUDIT2),
            ("outcome", "cancelled"),
            ("reason", REASON),
        ],
        None,
    ) {
        panic!("the audit cancelled close failed with {code}");
    }
}

/// Two state refusals after the work is done.
fn executed_tail(board: &Workflow, audit: &Workflow, host: &mut Host, dev: &str) {
    match one_step(board, host, ITEM_GOLD, "start", &[("id", ITEM_GOLD)], None) {
        Ok(()) => panic!("starting a closed item must be refused"),
        Err(code) => assert_eq!(code, "BOARD_WRONG_STATE"),
    }
    // The report node's own `always` edge explains the failed command with the
    // cancelled close, so the step returns; the refusal is what the host
    // captured, and it is compared with the direct path's.
    one_step(
        audit,
        host,
        ITEM_AUDIT,
        "report",
        &[("id", ITEM_AUDIT), ("commit", dev)],
        None,
    )
    .unwrap_or_else(|code| panic!("the always edge should explain the report: {code}"));
    let refused = host
        .captures
        .last()
        .and_then(|capture| capture.refusal.as_ref())
        .map(|(code, _)| code.as_str());
    assert_eq!(refused, Some("BOARD_WRONG_STATE"));
}

/// Compare the two paths, naming the first divergence.
fn compare(direct: &[Capture], executed: &[Capture]) {
    assert!(
        direct.len() == executed.len(),
        "the two paths took {} and {} operations:\n  direct: {:?}\n  executor: {:?}",
        direct.len(),
        executed.len(),
        direct
            .iter()
            .map(|capture| &capture.label)
            .collect::<Vec<_>>(),
        executed
            .iter()
            .map(|capture| &capture.label)
            .collect::<Vec<_>>()
    );
    for (index, (left, right)) in direct.iter().zip(executed).enumerate() {
        assert_eq!(
            left.label, right.label,
            "operation {index} has different names"
        );
        assert_eq!(
            left.command, right.command,
            "operation {} ({}): the commands differ",
            index, left.label
        );
        assert_eq!(
            left.refusal, right.refusal,
            "operation {} ({}): the refusals differ",
            index, left.label
        );
        assert_eq!(
            left.bytes,
            right.bytes,
            "operation {} ({}): the front matter differs\n--- direct ---\n{}\n--- executor ---\n{}",
            index,
            left.label,
            String::from_utf8_lossy(&left.bytes),
            String::from_utf8_lossy(&right.bytes)
        );
    }
}

/// Write the evidence artifact the item names.
fn evidence(direct: &[Capture], executed: &[Capture]) {
    assert_eq!(
        direct.len(),
        executed.len(),
        "the evidence names both paths"
    );
    let target = Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/replen-orchestrator"
    ))
    .join("../../target/evidence/A6.20b");
    if let Err(error) = fs::create_dir_all(&target) {
        panic!("cannot create {}: {error}", target.display());
    }
    let mut text = String::new();
    text.push_str("golden equivalence: PASS\n");
    text.push_str("paths: dispatch.py direct / board.toml executor\n");
    if let Err(error) = writeln!(text, "checkpoints: {}", direct.len()) {
        panic!("cannot write the evidence artifact: {error}");
    }
    for capture in direct {
        let written = writeln!(
            text,
            "  {}: {} {} bytes, refusal {:?}",
            capture.label,
            capture.command.join(" "),
            capture.bytes.len(),
            capture.refusal
        );
        if let Err(error) = written {
            panic!("cannot write the evidence artifact: {error}");
        }
    }
    text.push_str(
        "board: start, report, review pass, merge, conflict, resolution review, merge, reopen\n",
    );
    text.push_str("board: review fail, cancelled close, blocked report, two state refusals\n");
    text.push_str("audit: done close refusal, report, review pass, close done\n");
    text.push_str("audit: failing review to open, cancelled close\n");
    let path = target.join("golden-equivalence.txt");
    if let Err(error) = fs::write(&path, text) {
        panic!("cannot write {}: {error}", path.display());
    }
}

#[test]
fn the_board_runs_identically_through_dispatch_and_the_executor() {
    let direct = direct(&Fixture::build("golden-direct"));
    let executed = executed();
    compare(&direct, &executed);
    // The audit's cancelled close is the sixth document mismatch. The command
    // is compared to the direct path above, and its two flags are named here so
    // a reader can see what the checkpoint proves.
    let close = executed
        .iter()
        .find(|capture| capture.label == "close:A6.audit2")
        .unwrap_or_else(|| panic!("the audit cancelled close must be a checkpoint"));
    assert!(
        close
            .command
            .windows(2)
            .any(|pair| pair[0] == "--outcome" && pair[1] == "cancelled"),
        "{:?}",
        close.command
    );
    assert!(
        close
            .command
            .windows(2)
            .any(|pair| pair[0] == "--reason" && pair[1] == REASON),
        "{:?}",
        close.command
    );
    evidence(&direct, &executed);
}
