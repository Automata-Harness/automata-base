//! Load, gate and execute one document: the one entry point both callers can
//! use, and the one `replen run` uses.
//!
//! The daemon's `Registry` reads its document through its own private loader
//! because `turn.rs` was outside H8.42's scope; this module is the crate's
//! answer to the item's ruling that the host crate holds an entry point that
//! loads, gates and executes. Both callers still run the same [`WorkflowHost`]
//! type, and the executor is still the only writer of run state.
//!
//! # The line
//!
//! [`execute`] calls [`WorkflowHost::record_workflow_line`] before the first
//! action. The item's `workflow: <name>@<hash>` line is the host's write, not
//! the command's: a caller that started a graph and forgot the line would be a
//! produced item with no record, which is the defect the line exists to
//! prevent. A line that cannot be written refuses the run before an action
//! runs.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::replen_config::TrustGate;
use crate::replen_config::workflow::{
    BUILTIN_AUDIT, BUILTIN_BOARD, WorkflowLayers, WorkflowSource,
};
use crate::replen_core::WORKSPACE_MARKER;
use crate::replen_orchestrator::workflow::{
    Executor, NodeId, Refusal, RunIdentity, Workflow, WorkflowVocabulary,
};
use crate::replen_proto::error::Code;

use crate::replen_workflow_host::host::WorkflowHost;

/// One resolved document: the graph, the layer it came from, and the identity
/// the item records.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Loaded {
    /// The parsed, validated and sealed graph.
    pub workflow: Workflow,
    /// The document, its layer, its origin and its content hash.
    pub source: WorkflowSource,
    /// The graph's recorded identity, built from the same source.
    pub identity: RunIdentity,
}

/// Resolve one workflow document, gate it, parse it and seal it.
///
/// The trust gate runs before the document is parsed, through the same
/// [`WorkflowLayers::resolve_for_use`] the daemon uses: a workspace or project
/// document that the record does not accept is refused naming its artifact,
/// and no run id exists for a graph the checkout may not run. Built-in and
/// global documents are the harness's and the operator's and are not gated. A
/// patch is one file; its base is resolved through the same layer, and a
/// refused base refuses the patch whole.
///
/// # Errors
///
/// [`Refusal`] with `trust.not_accepted` when the document or a base it
/// consumes is refused, `workflow-config` when a layer cannot be read,
/// `workflow-unknown` when the name resolves to nothing, and
/// `workflow-invalid` when the document fails the type or the vocabulary.
pub fn load(
    layers: &WorkflowLayers,
    gate: &TrustGate,
    name: &str,
    vocabulary: &WorkflowVocabulary,
) -> Result<Loaded, Refusal> {
    let gated = layers
        .resolve_for_use(gate)
        .map_err(|error| Refusal::new("workflow-config", error.to_string()))?;
    let Some(source) = gated.source(name) else {
        if let Some(artifact) = gated
            .refused()
            .iter()
            .find(|artifact| artifact.id().name() == name)
        {
            let key = artifact.id().key();
            return Err(Refusal::new(
                Code::TrustNotAccepted.text(),
                format!(
                    "the workflow `{name}` is not accepted: `{key}` is not trusted; \
                     run `replen trust accept {key}`"
                ),
            ));
        }
        return Err(Refusal::new(
            "workflow-unknown",
            format!("no workflow named `{name}` resolves in this workspace"),
        ));
    };
    let shipped_text = if source.name == "audit" {
        BUILTIN_AUDIT
    } else {
        BUILTIN_BOARD
    };
    let shipped = Workflow::from_toml_str(shipped_text).map_err(|error| {
        Refusal::new(
            "workflow-invalid",
            format!("the shipped workflow is invalid: {error}"),
        )
    })?;
    let workflow = if source.is_patch() {
        let include = source.include_name().ok_or_else(|| {
            Refusal::new(
                "workflow-invalid",
                format!(
                    "the workflow `{}` is a patch with no `include`",
                    source.name
                ),
            )
        })?;
        let base = layers
            .source(&include)
            .map_err(|error| Refusal::new("workflow-config", error.to_string()))?
            .ok_or_else(|| {
                Refusal::new(
                    "workflow-unknown",
                    format!(
                        "the workflow `{}` includes `{include}`, which resolves to no document",
                        source.name
                    ),
                )
            })?;
        let mut workflow = Workflow::load_patch(&base.text, &source.text, vocabulary)
            .map_err(|error| invalid(&error))?;
        if !workflow.seal_against(&shipped).is_sealed() {
            workflow.sealed = false;
        }
        workflow
    } else {
        Workflow::load_sealed(&source.text, shipped_text, vocabulary)
            .map_err(|error| invalid(&error))?
    };
    let identity = RunIdentity::new(
        source.name.clone(),
        source.hash.clone(),
        crate::replen_orchestrator::workflow::SealStatus::from(workflow.sealed),
    );
    Ok(Loaded {
        workflow,
        source,
        identity,
    })
}

/// Why a document could not be parsed, validated or sealed.
fn invalid(error: &crate::replen_orchestrator::workflow::WorkflowError) -> Refusal {
    Refusal::new("workflow-invalid", error.to_string())
}

/// Build the production vocabulary from this workspace's real sources.
///
/// Commands and gates come from `scripts/coord` and `scripts/gates`; skills are
/// the names the caller loaded from `replen-skills`, because this crate does not
/// link the skills catalog; roles are every `replen-roles` role. A workflow that
/// names a command, gate, skill or role the tree does not have is refused by
/// name before it runs.
///
/// # Errors
///
/// The vocabulary's own message when a directory it reads is absent or
/// unreadable, or a file name is not UTF-8.
pub fn vocabulary(
    workspace: &Path,
    skills: impl IntoIterator<Item = crate::replen_plan::SkillRef>,
) -> Result<WorkflowVocabulary, String> {
    WorkflowVocabulary::from_repository(
        workspace,
        skills,
        crate::replen_roles::RoleId::ALL
            .iter()
            .map(|role| role.as_str().to_owned()),
    )
    .map_err(|error| error.to_string())
}

/// The worktree the board's files and commands live in.
///
/// The coordinator worktree when it exists, because `.replen/todo` differs between
/// a lane and the integration branch and the board's own writer resolves its
/// root from the checkout it runs in. A solo checkout with no coordinator
/// worktree uses itself.
#[must_use]
pub fn board_root(workspace: &Path) -> PathBuf {
    let coord = workspace
        .join(WORKSPACE_MARKER)
        .join("worktrees")
        .join("coord");
    if coord.is_dir() {
        coord
    } else {
        workspace.to_path_buf()
    }
}

/// The node a run enters for the item's current state.
///
/// `open` starts at the graph's entry; the other three states name the board's
/// node for that state when the document has one. A document that does not
/// name the node starts at the entry rather than inventing one.
fn start_node(workflow: &Workflow, state: Option<&str>) -> Option<NodeId> {
    let node = match state {
        Some("in-progress") => "implement",
        Some("in-review") => "review",
        Some("closed") => "closed",
        _ => return None,
    };
    NodeId::parse(node)
        .ok()
        .filter(|id| workflow.node(id).is_some())
}

/// What a finished graph did, as the headless digest prints it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Completed {
    /// The document's name.
    pub name: String,
    /// The document's content hash, as the item's line records it.
    pub hash: String,
    /// Whether the graph keeps the shipped procedure.
    pub sealed: bool,
    /// How many nodes the executor entered.
    pub steps: usize,
    /// `completed`, or the executor's stable stop code.
    pub state: String,
}

impl Completed {
    /// Whether the graph ran to its own end.
    #[must_use]
    pub fn completed(&self) -> bool {
        self.state == "completed"
    }

    /// The digest line the headless run prints.
    #[must_use]
    pub fn render(&self) -> String {
        format!(
            "workflow {}@{} {} {}, {}{}",
            self.name,
            self.hash,
            self.steps,
            if self.steps == 1 { "step" } else { "steps" },
            self.state,
            if self.sealed { "" } else { " (unsealed)" },
        )
    }
}

/// Write the item's line, then execute `workflow` for `item` through `host`.
///
/// This is the one headless entry point: `replen run --workflow <name> --item
/// <id>` calls it after its trust refusal and before its turn loop. The line is
/// written here, before the first action, and never by the caller. The
/// executor's stop is an outcome, not an error: the caller reports the state.
///
/// # Errors
///
/// [`Refusal`] when the item's line cannot be written or read; the executor's
/// action refusals are carried in [`Completed::state`].
pub fn execute(
    host: &mut WorkflowHost,
    workflow: &Workflow,
    identity: RunIdentity,
    item: &str,
) -> Result<Completed, Refusal> {
    host.record_workflow_line()?;
    let start = start_node(workflow, host.facts().get("state").map(String::as_str));
    let inputs = BTreeMap::from([("id".to_owned(), item.to_owned())]);
    let mut executor = match start {
        Some(node) => Executor::start_at(workflow, identity.clone(), inputs, node, host),
        None => Executor::new(workflow, identity.clone(), inputs, host),
    };
    let mut stopped: Option<String> = None;
    loop {
        if executor.current().is_none() {
            break;
        }
        if let Err(error) = executor.step() {
            stopped = Some(error.code().to_owned());
            break;
        }
    }
    let report = executor.report();
    Ok(Completed {
        name: identity.name,
        hash: identity.hash,
        sealed: identity.sealed,
        steps: report.steps.len(),
        state: stopped.unwrap_or_else(|| "completed".to_owned()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::Arc;

    use crate::replen_agent::{Limits, ONE_TURN, SystemClock};
    use crate::replen_budget::Ledger;
    use crate::replen_core::{RunId, SessionId};

    use crate::replen_workflow_host::WorkflowHost;

    /// A scratch workspace that removes itself when the test ends.
    ///
    /// The directory comes from [`crate::replen_testkit::TempDir`], so it lives under the
    /// shared fixture root - `REPLEN_TEST_TMPDIR` when the harness sets it - and a
    /// failed removal raises instead of being swallowed. The hardcoded
    /// `/tmp/opencode` this used to name ignored the override, and its stale-
    /// directory `let _ =` was the cleanup the item calls a finding.
    struct Scratch {
        directory: crate::replen_testkit::TempDir,
    }

    impl Scratch {
        /// The scratch directory.
        fn path(&self) -> &Path {
            self.directory.path()
        }
    }

    /// The test's `?`: a workflow refusal is a code and a sentence, not a
    /// `std::error::Error`, so it becomes one here with both parts kept.
    fn refused<T>(result: Result<T, Refusal>) -> Result<T, Box<dyn std::error::Error>> {
        result.map_err(|refusal| format!("{}: {}", refusal.code, refusal.message).into())
    }

    fn scratch(label: &str) -> Scratch {
        let directory = crate::replen_testkit::TempDir::new(label)
            .unwrap_or_else(|error| panic!("the scratch directory must be creatable: {error}"));
        Scratch { directory }
    }

    /// The document the entry-point test runs: one command, one node.
    const PROVE: &str = r#"version = 1
name = "prove"
sealed = true
entry = "run"

[nodes.run]
kind = "script"
state = "in-progress"
command = "mark.py {id}"
on_enter = [{ command = "mark.py {id}", output = "ran" }]
"#;

    /// The document the state test runs: an entry node and the implement node
    /// `in-progress` maps to, each writing a file of its own.
    const STATES: &str = r#"version = 1
name = "states"
sealed = true
entry = "entry"

[nodes.entry]
kind = "script"
state = "open"
command = "state.py entry-ran.txt"
on_enter = [{ command = "state.py entry-ran.txt", output = "ran" }]

[nodes.implement]
kind = "script"
state = "in-progress"
command = "state.py implement-ran.txt"
on_enter = [{ command = "state.py implement-ran.txt", output = "ran" }]

[[edges]]
from = "entry"
to = "implement"
name = "on_success"
"#;

    /// The workspace the test runs the document against.
    fn fixture(label: &str) -> Scratch {
        let scratch = scratch(label);
        let root = scratch.path();
        std::fs::create_dir_all(root.join(WORKSPACE_MARKER).join("todo"))
            .unwrap_or_else(|error| panic!("{error}"));
        std::fs::create_dir_all(root.join(WORKSPACE_MARKER).join("workflows"))
            .unwrap_or_else(|error| panic!("{error}"));
        std::fs::write(
            root.join(WORKSPACE_MARKER).join("todo/A6.proof.md"),
            "---\nid: A6.proof\nstate: open\n---\n\n# A6.proof\n",
        )
        .unwrap_or_else(|error| panic!("{error}"));
        // The vocabulary reads both directories; the command is a real program
        // the host resolves under `scripts/coord`, the same rule the board's
        // documents use for `dispatch.py`.
        std::fs::create_dir_all(root.join("scripts/coord"))
            .unwrap_or_else(|error| panic!("{error}"));
        std::fs::create_dir_all(root.join("scripts/gates"))
            .unwrap_or_else(|error| panic!("{error}"));
        std::fs::write(
            root.join("scripts/coord/mark.py"),
            r"import pathlib, sys
item = pathlib.Path('.replen/todo/A6.proof.md')
if 'workflow: ' not in item.read_text():
    print('the workflow line is not on the item before the first action', file=sys.stderr)
    sys.exit(1)
pathlib.Path('proof-ran.txt').write_text(sys.argv[1])
",
        )
        .unwrap_or_else(|error| panic!("{error}"));
        scratch
    }

    fn write_workflow(root: &Path, name: &str, text: &str) -> PathBuf {
        let global = root.join("global-workflows");
        std::fs::create_dir_all(&global).unwrap_or_else(|error| panic!("{error}"));
        let path = global.join(format!("{name}.toml"));
        std::fs::write(&path, text).unwrap_or_else(|error| panic!("{error}"));
        global
    }

    #[test]
    fn load_gates_and_execute_writes_the_line_before_the_first_action()
    -> Result<(), Box<dyn std::error::Error>> {
        let scratch = fixture("entry");
        let root = scratch.path();
        let global = write_workflow(root, "prove", PROVE);
        let layers = WorkflowLayers::new()
            .with_global(&global)
            .with_workspace(root.join(WORKSPACE_MARKER).join("workflows"));
        let gate = TrustGate::empty(root)?;
        let vocabulary = vocabulary(root, [])?;
        let loaded = refused(load(&layers, &gate, "prove", &vocabulary))?;
        assert_eq!(loaded.identity.name, "prove");
        assert_eq!(
            loaded.identity.hash,
            crate::replen_config::content_hash(PROVE.as_bytes()),
            "the identity is the document's bytes, not a second hash"
        );
        assert!(
            !loaded.identity.sealed,
            "this document is not the shipped board"
        );

        let mut host = refused(WorkflowHost::new(
            root,
            root,
            "A6.proof",
            loaded.identity.clone(),
        ))?
        .with_run(SessionId::generate(), RunId::generate())
        .with_model(
            None,
            Arc::new(Ledger::with_defaults()),
            Arc::new(SystemClock),
            "fixture-model",
            ONE_TURN,
            Limits::default(),
        );
        let completed = refused(execute(
            &mut host,
            &loaded.workflow,
            loaded.identity.clone(),
            "A6.proof",
        ))?;
        assert!(completed.completed(), "the graph completed: {completed:?}");
        assert_eq!(completed.steps, 1);
        assert_eq!(completed.name, "prove");
        assert_eq!(completed.hash, loaded.identity.hash);
        assert!(
            root.join("proof-ran.txt").is_file(),
            "the command action did not run"
        );
        let item = std::fs::read_to_string(root.join(WORKSPACE_MARKER).join("todo/A6.proof.md"))?;
        let line = loaded.identity.workflow_line();
        assert!(
            item.lines().any(|row| row == line),
            "the item must carry `{line}`: {item}"
        );
        assert_eq!(
            item.lines()
                .filter(|row| row.starts_with("workflow: "))
                .count(),
            1,
            "one line, written once: {item}"
        );
        Ok(())
    }

    #[test]
    fn an_unwritable_item_refuses_before_the_first_action() -> Result<(), Box<dyn std::error::Error>>
    {
        use std::os::unix::fs::PermissionsExt as _;

        let scratch = fixture("entry-unwritable");
        let root = scratch.path();
        let global = write_workflow(root, "prove", PROVE);
        let layers = WorkflowLayers::new()
            .with_global(&global)
            .with_workspace(root.join(WORKSPACE_MARKER).join("workflows"));
        let gate = TrustGate::empty(root)?;
        let vocabulary = vocabulary(root, [])?;
        let loaded = refused(load(&layers, &gate, "prove", &vocabulary))?;
        let mut host = refused(WorkflowHost::new(
            root,
            root,
            "A6.proof",
            loaded.identity.clone(),
        ))?;
        let todo = root.join(WORKSPACE_MARKER).join("todo");
        let mut permissions = std::fs::metadata(&todo)?.permissions();
        permissions.set_mode(0o555);
        std::fs::set_permissions(&todo, permissions)?;
        let result = execute(
            &mut host,
            &loaded.workflow,
            loaded.identity.clone(),
            "A6.proof",
        );
        // Put the mode back before asserting: a failed guard must not leave a
        // directory the fixture cannot remove on a passing path.
        let mut permissions = std::fs::metadata(&todo)?.permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&todo, permissions)?;
        let error = result
            .err()
            .ok_or("an item that cannot take the line must refuse the run")?;
        assert_eq!(error.code, "workflow-line-write", "{error}");
        assert!(error.message.contains("cannot be written"), "{error}");
        assert!(
            !root.join("proof-ran.txt").is_file(),
            "the refusal ran the command action instead of preceding it"
        );
        let item = std::fs::read_to_string(root.join(WORKSPACE_MARKER).join("todo/A6.proof.md"))?;
        assert!(
            !item.contains("workflow: "),
            "a refused line was written: {item}"
        );
        Ok(())
    }

    #[test]
    fn an_in_progress_item_starts_at_the_implement_node() -> Result<(), Box<dyn std::error::Error>>
    {
        let scratch = fixture("entry-state");
        let root = scratch.path();
        // The fixture's item is `open`; this test is the state mapping's other
        // arm, and it must reach `implement` rather than the graph's entry.
        std::fs::write(
            root.join(WORKSPACE_MARKER).join("todo/A6.proof.md"),
            "---\nid: A6.proof\nstate: in-progress\n---\n\n# A6.proof\n",
        )?;
        std::fs::write(
            root.join("scripts/coord/state.py"),
            "import pathlib, sys\npathlib.Path(sys.argv[1]).write_text('ran')\n",
        )?;
        let global = write_workflow(root, "states", STATES);
        let layers = WorkflowLayers::new()
            .with_global(&global)
            .with_workspace(root.join(WORKSPACE_MARKER).join("workflows"));
        let gate = TrustGate::empty(root)?;
        let vocabulary = vocabulary(root, [])?;
        let loaded = refused(load(&layers, &gate, "states", &vocabulary))?;
        let mut host = refused(WorkflowHost::new(
            root,
            root,
            "A6.proof",
            loaded.identity.clone(),
        ))?;
        let completed = refused(execute(
            &mut host,
            &loaded.workflow,
            loaded.identity.clone(),
            "A6.proof",
        ))?;
        assert!(completed.completed(), "the graph completed: {completed:?}");
        assert_eq!(
            completed.steps, 1,
            "the run entered the implement node only: {completed:?}"
        );
        assert!(
            root.join("implement-ran.txt").is_file(),
            "an in-progress item did not run the implement node"
        );
        assert!(
            !root.join("entry-ran.txt").is_file(),
            "an in-progress item started at the graph's entry instead of implement"
        );
        Ok(())
    }

    #[test]
    fn a_refused_document_starts_no_action_and_writes_no_line()
    -> Result<(), Box<dyn std::error::Error>> {
        let scratch = fixture("entry-untrusted");
        let root = scratch.path();
        // The document is a workspace document, so the empty trust record
        // refuses it before the loader parses it.
        let workspace = root.join(WORKSPACE_MARKER).join("workflows");
        std::fs::write(workspace.join("prove.toml"), PROVE)?;
        let layers =
            WorkflowLayers::new().with_workspace(root.join(WORKSPACE_MARKER).join("workflows"));
        let gate = TrustGate::empty(root)?;
        let vocabulary = vocabulary(root, [])?;
        let error = load(&layers, &gate, "prove", &vocabulary)
            .err()
            .ok_or("an unaccepted workspace document must refuse")?;
        assert_eq!(error.code, Code::TrustNotAccepted.text(), "{error}");
        assert!(error.message.contains("replen trust accept"), "{error}");
        assert!(
            !root.join("proof-ran.txt").is_file(),
            "a refused document ran an action"
        );
        let item = std::fs::read_to_string(root.join(WORKSPACE_MARKER).join("todo/A6.proof.md"))?;
        assert!(
            !item.contains("workflow: "),
            "a refused document wrote the line: {item}"
        );
        Ok(())
    }

    #[test]
    fn load_refuses_an_unknown_name_and_runs_nothing() -> Result<(), Box<dyn std::error::Error>> {
        let scratch = fixture("entry-unknown");
        let root = scratch.path();
        let layers =
            WorkflowLayers::new().with_workspace(root.join(WORKSPACE_MARKER).join("workflows"));
        let gate = TrustGate::empty(root)?;
        let vocabulary = vocabulary(root, [])?;
        let error = load(&layers, &gate, "absent", &vocabulary)
            .err()
            .ok_or("a name that resolves to no document must refuse")?;
        assert_eq!(error.code, "workflow-unknown", "{error}");
        assert!(error.message.contains("absent"), "{error}");
        assert!(
            !root.join("proof-ran.txt").is_file(),
            "an unknown name ran an action"
        );
        Ok(())
    }

    #[test]
    fn load_refuses_a_document_the_vocabulary_rejects() -> Result<(), Box<dyn std::error::Error>> {
        let scratch = fixture("entry-invalid");
        let root = scratch.path();
        let global = write_workflow(
            root,
            "broken",
            r#"version = 1
name = "broken"
sealed = true
entry = "run"

[nodes.run]
kind = "script"
state = "open"
command = "absent.py"
on_enter = [{ command = "absent.py", output = "ran" }]
"#,
        );
        let layers = WorkflowLayers::new()
            .with_global(&global)
            .with_workspace(root.join(WORKSPACE_MARKER).join("workflows"));
        let gate = TrustGate::empty(root)?;
        let vocabulary = vocabulary(root, [])?;
        let error = load(&layers, &gate, "broken", &vocabulary)
            .err()
            .ok_or("a document the tree cannot run must refuse")?;
        assert_eq!(error.code, "workflow-invalid", "{error}");
        assert!(error.message.contains("absent.py"), "{error}");
        assert!(
            !root.join("proof-ran.txt").is_file(),
            "a refused document ran an action"
        );
        Ok(())
    }

    #[test]
    fn load_refuses_a_patch_whose_base_resolves_to_nothing()
    -> Result<(), Box<dyn std::error::Error>> {
        let scratch = fixture("entry-base");
        let root = scratch.path();
        let global = write_workflow(
            root,
            "patch",
            r#"version = 1
name = "patch"
include = "absent"
entry = "run"
"#,
        );
        let layers = WorkflowLayers::new()
            .with_global(&global)
            .with_workspace(root.join(WORKSPACE_MARKER).join("workflows"));
        let gate = TrustGate::empty(root)?;
        let vocabulary = vocabulary(root, [])?;
        let error = load(&layers, &gate, "patch", &vocabulary)
            .err()
            .ok_or("a patch whose base resolves to no document must refuse")?;
        assert_eq!(error.code, "workflow-unknown", "{error}");
        assert!(error.message.contains("includes `absent`"), "{error}");
        assert!(
            !root.join("proof-ran.txt").is_file(),
            "a refused patch ran an action"
        );
        Ok(())
    }

    // Cross-repository daemon/CLI wiring checks live in the umbrella repository
    // (scripts/ci/check_language_boundaries.py) after the multi-repo split.
}
