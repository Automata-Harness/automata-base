//! Turning one candidate node into a draft package, and letting the clean room
//! decide whether it is tested.
//!
//! # The model proposes, the validator decides
//!
//! A [`Synthesis`] is the typed shape a model emits: a name, a description, a
//! module, a test file, fixtures, the dependencies and permissions it needs, the
//! hardcoded values it generalized, and the captured examples it preserved. It
//! is a proposal, not a write: [`synthesize`] validates every claim before a
//! directory appears, and the refusals are the point of the module.
//!
//! The three claims that matter are checked mechanically:
//!
//! - **A hardcoded value became a parameter.** Every magic literal in the mined
//!   source must be named by a [`Generalization`], and the value must be gone
//!   from the generated module. A model that says "generalized" without moving
//!   the literal is refused.
//! - **Behaviour is preserved on captured examples.** Every [`CapturedExample`]
//!   must appear by id in the generated test file. With no examples there is
//!   nothing to preserve, and the proposal is refused rather than shipped
//!   synthetic by accident.
//! - **Dependencies and permissions are declared.** Every import the module
//!   makes is either standard library or a pinned requirement, and every
//!   permission is `network`, `subprocess` or a `read:`/`write:` grant.
//!
//! A model may also answer "this should stay a session helper". That answer is
//! [`SynthesisVerdict::StaySessionHelper`], it writes nothing, and it is a
//! success: refusing to package a one-off is the behaviour the whole module is
//! for.
//!
//! # Tested is derived, never stored
//!
//! [`test_state`] maps a clean-room verdict to [`TestState`]. There is no field
//! on a draft that says `tested`, because a stored flag would survive the edit
//! that broke the module. [`run_clean_room`] runs [`crate::replen_skills::cleanroom`] over the
//! draft's own `SKILL.toml`, so the answer comes from the same room that S5.5
//! built.

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use toml::{Table, Value};

use crate::replen_skills::author::{Author, AuthorError, Draft};
use crate::replen_skills::cleanroom::{self, CleanRoomError, RoomReport};
use crate::replen_skills::error::SkillError;
use crate::replen_skills::manifest::{self, MANIFEST};
use crate::replen_skills::schema::{Grant, Layer, SkillName, is_identifier};

use super::distill::{CandidateNode, TestState, magic_literals, scan};

/// The instruction page a distilled draft starts with.
const PAGE: &str = "\
Use this skill when the same shape of input recurs. It was distilled from a\
 session helper, and the session that produced it is gone: every value the\
 helper read from that session is now a parameter, and the examples in the\
 fixtures are the behaviour the draft must preserve.";

/// The standard library modules a distilled module may import without a
/// declaration. A third-party module needs a pinned requirement.
const STDLIB: [&str; 20] = [
    "__future__",
    "abc",
    "collections",
    "dataclasses",
    "decimal",
    "enum",
    "functools",
    "itertools",
    "json",
    "math",
    "pathlib",
    "re",
    "statistics",
    "string",
    "textwrap",
    "types",
    "typing",
    "unicodedata",
    "urllib",
    "uuid",
];

/// One captured example the draft must keep working for.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct CapturedExample {
    /// The id the generated test names.
    pub id: String,
    /// The call, recorded by the session.
    pub call: String,
    /// The expected result, recorded by the session.
    pub expected: String,
}

/// One hardcoded value the proposal moved into a parameter.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Generalization {
    /// The literal as it appeared in the session's source.
    pub hardcoded: String,
    /// The parameter that replaced it.
    pub parameter: String,
}

/// One file the draft ships beside its module and test.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Fixture {
    /// The file name, relative to `fixtures/`.
    pub name: String,
    /// The file's contents.
    pub contents: String,
}

/// What a model proposes for one candidate.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Synthesis {
    /// The draft's slug.
    pub name: String,
    /// The catalog description, which must say when to use it.
    pub description: String,
    /// Whether to package it or leave it a session helper.
    pub verdict: SynthesisVerdict,
    /// The Python module, which defines `run`.
    pub module: String,
    /// The test file, which names every captured example.
    pub tests: String,
    /// The fixtures the tests read.
    pub fixtures: Vec<Fixture>,
    /// The skills this draft depends on.
    pub dependencies: Vec<String>,
    /// The pinned Python distributions the module imports.
    pub requirements: Vec<String>,
    /// The permissions the module needs.
    pub permissions: Vec<String>,
    /// The hardcoded values that became parameters.
    pub generalizations: Vec<Generalization>,
    /// The captured examples the tests replay.
    pub examples: Vec<CapturedExample>,
}

impl Synthesis {
    /// A package proposal with every list empty.
    #[must_use]
    pub fn package(name: &str, description: &str) -> Self {
        Self {
            name: name.to_owned(),
            description: description.to_owned(),
            verdict: SynthesisVerdict::Package,
            module: String::new(),
            tests: String::new(),
            fixtures: Vec::new(),
            dependencies: Vec::new(),
            requirements: Vec::new(),
            permissions: Vec::new(),
            generalizations: Vec::new(),
            examples: Vec::new(),
        }
    }

    /// The proposal that leaves the helper in the session.
    #[must_use]
    pub fn session_helper(name: &str, reason: &str) -> Self {
        Self {
            name: name.to_owned(),
            description: String::new(),
            verdict: SynthesisVerdict::StaySessionHelper {
                reason: reason.to_owned(),
            },
            module: String::new(),
            tests: String::new(),
            fixtures: Vec::new(),
            dependencies: Vec::new(),
            requirements: Vec::new(),
            permissions: Vec::new(),
            generalizations: Vec::new(),
            examples: Vec::new(),
        }
    }
}

/// What the model says should happen.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum SynthesisVerdict {
    /// Package it as a draft.
    Package,
    /// Leave it a session helper, with a reason.
    StaySessionHelper {
        /// Why packaging it would be wrong.
        reason: String,
    },
}

/// A draft package on disk, before any clean-room run.
#[derive(Clone, Debug)]
pub struct DraftPackage {
    /// The authoring surface's draft handle.
    pub draft: Draft,
    /// The `SKILL.toml` that was written.
    pub manifest: PathBuf,
    /// The module that was written.
    pub module: PathBuf,
    /// The test file that was written.
    pub test: PathBuf,
    /// The fixture files that were written.
    pub fixtures: Vec<PathBuf>,
}

/// The result of a synthesis proposal.
#[derive(Clone, Debug)]
pub enum SynthesisOutcome {
    /// A validated draft package.
    Draft(Box<DraftPackage>),
    /// The model's answer was "leave it in the session".
    StaySessionHelper {
        /// The reason it stays.
        reason: String,
    },
}

/// What synthesis can refuse.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum SynthesisError {
    /// The name is not a slug.
    Name {
        /// The name as proposed.
        name: String,
        /// The parser's reason.
        reason: String,
    },
    /// The module does not define the tool the manifest names.
    MissingTool,
    /// A package with no captured example has nothing to preserve.
    NoCapturedExamples,
    /// A captured example has no test.
    UntestedExample {
        /// The example id.
        id: String,
    },
    /// A magic literal in the mined source was not generalized.
    Ungeneralized {
        /// The literal that stayed hardcoded.
        literal: String,
    },
    /// A generalization names a literal the module still contains.
    NotReplaced {
        /// The literal that is still written.
        literal: String,
    },
    /// A generalization names a parameter that is not an identifier.
    InvalidParameter {
        /// The parameter as proposed.
        parameter: String,
    },
    /// The module imports a third-party module no requirement declares.
    UndeclaredDependency {
        /// The imported root module.
        module: String,
    },
    /// A requirement is not `distribution==version`.
    UnpinnedRequirement {
        /// The requirement as proposed.
        requirement: String,
    },
    /// A permission is not a capability this tree knows.
    UnknownPermission {
        /// The permission as proposed.
        permission: String,
    },
    /// A fixture name would escape the draft's directory.
    UnsafeFixture {
        /// The fixture name as proposed.
        name: String,
    },
    /// A component refused its part of the package.
    Component {
        /// A stable code naming the component.
        code: &'static str,
        /// The component's own message.
        message: String,
    },
}

impl SynthesisError {
    /// The stable code a pane branches on.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Name { .. } => "SYNTHESIS_NAME",
            Self::MissingTool => "SYNTHESIS_NO_TOOL",
            Self::NoCapturedExamples => "SYNTHESIS_NO_EXAMPLES",
            Self::UntestedExample { .. } => "SYNTHESIS_UNTESTED_EXAMPLE",
            Self::Ungeneralized { .. } => "SYNTHESIS_UNGENERALIZED",
            Self::NotReplaced { .. } => "SYNTHESIS_NOT_REPLACED",
            Self::InvalidParameter { .. } => "SYNTHESIS_PARAMETER",
            Self::UndeclaredDependency { .. } => "SYNTHESIS_DEPENDENCY",
            Self::UnpinnedRequirement { .. } => "SYNTHESIS_REQUIREMENT",
            Self::UnknownPermission { .. } => "SYNTHESIS_PERMISSION",
            Self::UnsafeFixture { .. } => "SYNTHESIS_FIXTURE",
            Self::Component { code, .. } => code,
        }
    }
}

impl fmt::Display for SynthesisError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Name { name, reason } => {
                write!(formatter, "`{name}` is not a skill name: {reason}")
            }
            Self::MissingTool => formatter.write_str(
                "the module defines no `run`, which is the tool the draft's manifest names",
            ),
            Self::NoCapturedExamples => formatter.write_str(
                "the draft has no captured example, so its behaviour cannot be preserved; answer \
                 `StaySessionHelper` instead",
            ),
            Self::UntestedExample { id } => write!(
                formatter,
                "captured example `{id}` is named by no test, so nothing proves the behaviour"
            ),
            Self::Ungeneralized { literal } => write!(
                formatter,
                "the hardcoded value `{literal}` was not generalized into a parameter"
            ),
            Self::NotReplaced { literal } => write!(
                formatter,
                "the module still contains the hardcoded value `{literal}` after claiming to \
                 generalize it"
            ),
            Self::InvalidParameter { parameter } => {
                write!(formatter, "`{parameter}` is not a Python identifier")
            }
            Self::UndeclaredDependency { module } => write!(
                formatter,
                "the module imports `{module}`, which no pinned requirement declares"
            ),
            Self::UnpinnedRequirement { requirement } => write!(
                formatter,
                "`{requirement}` is not pinned; a requirement is `distribution==version`"
            ),
            Self::UnknownPermission { permission } => write!(
                formatter,
                "`{permission}` is not a capability; use `network`, `subprocess` or `read:<path>`",
            ),
            Self::UnsafeFixture { name } => write!(
                formatter,
                "fixture `{name}` is not a plain file name inside the draft's fixtures directory"
            ),
            Self::Component { code, message } => write!(formatter, "{code}: {message}"),
        }
    }
}

impl std::error::Error for SynthesisError {}

impl From<AuthorError> for SynthesisError {
    fn from(error: AuthorError) -> Self {
        Self::Component {
            code: error.code(),
            message: error.to_string(),
        }
    }
}

impl From<SkillError> for SynthesisError {
    fn from(error: SkillError) -> Self {
        Self::Component {
            code: error.code(),
            message: error.to_string(),
        }
    }
}

impl From<CleanRoomError> for SynthesisError {
    fn from(error: CleanRoomError) -> Self {
        Self::Component {
            code: error.code(),
            message: error.to_string(),
        }
    }
}

/// Validate a proposal and, when it packages, write the draft.
///
/// A refusal writes nothing that validation could have caught; a refusal from
/// the authoring surface after the files were written leaves the draft where it
/// is, because the pane's next action is to inspect it.
///
/// # Errors
///
/// Every [`SynthesisError`] variant except the component passthroughs is a
/// defect in the proposal itself.
pub fn synthesize(
    author: &Author,
    node: &CandidateNode,
    proposal: &Synthesis,
) -> Result<SynthesisOutcome, SynthesisError> {
    if let SynthesisVerdict::StaySessionHelper { reason } = &proposal.verdict {
        let reason = reason.trim();
        if reason.is_empty() {
            return Err(SynthesisError::Component {
                code: "SYNTHESIS_HELPER_REASON",
                message: String::from(
                    "a decision to keep the helper needs a reason the next reader can act on",
                ),
            });
        }
        return Ok(SynthesisOutcome::StaySessionHelper {
            reason: reason.to_owned(),
        });
    }

    validate(node, proposal)?;

    let name = SkillName::parse(&proposal.name).map_err(|reason| SynthesisError::Name {
        name: proposal.name.clone(),
        reason: reason.to_string(),
    })?;
    let draft = author.scaffold(&proposal.name, &proposal.description)?;
    let directory = draft.directory().to_path_buf();
    let module_name = name.as_str().replace('-', "_");
    let manifest_path = directory.join(MANIFEST);
    let module_path = directory.join(format!("{module_name}.py"));
    let test_path = directory.join(format!("test_{module_name}.py"));

    write(
        &manifest_path,
        &render_manifest(&name, proposal, &module_name)?,
    )?;
    write(&module_path, &proposal.module)?;
    write(&test_path, &proposal.tests)?;

    let mut fixture_paths = Vec::with_capacity(proposal.fixtures.len());
    for fixture in &proposal.fixtures {
        let path = directory.join("fixtures").join(&fixture.name);
        write(&path, &fixture.contents)?;
        fixture_paths.push(path);
    }

    // The parser is the contract: a generated manifest it refuses is a synthesis
    // defect, and the finding names the key.
    let _ = manifest::parse(&manifest_path, Layer::Workspace)?;
    let report = author.validate(&proposal.name)?;
    if !report.is_clean() {
        let first = report.findings().first().map_or_else(
            || String::from("a finding with no message"),
            ToString::to_string,
        );
        return Err(SynthesisError::Component {
            code: "SYNTHESIS_FINDINGS",
            message: format!("{} findings; the first is {first}", report.findings().len()),
        });
    }

    Ok(SynthesisOutcome::Draft(Box::new(DraftPackage {
        draft,
        manifest: manifest_path,
        module: module_path,
        test: test_path,
        fixtures: fixture_paths,
    })))
}

/// The checks a package proposal must pass before anything is written.
fn validate(node: &CandidateNode, proposal: &Synthesis) -> Result<(), SynthesisError> {
    if let Err(reason) = SkillName::parse(&proposal.name) {
        return Err(SynthesisError::Name {
            name: proposal.name.clone(),
            reason: reason.to_string(),
        });
    }
    if !scan(&proposal.module).words.contains("run") {
        return Err(SynthesisError::MissingTool);
    }
    validate_examples(proposal)?;
    validate_generalizations(node, proposal)?;
    validate_requirements(proposal)?;
    validate_permissions(proposal)?;
    validate_dependencies(proposal)?;
    validate_fixtures(proposal)
}

/// Every captured example must be replayed by a test.
fn validate_examples(proposal: &Synthesis) -> Result<(), SynthesisError> {
    if proposal.examples.is_empty() {
        return Err(SynthesisError::NoCapturedExamples);
    }
    for example in &proposal.examples {
        if !proposal.tests.contains(&example.id) {
            return Err(SynthesisError::UntestedExample {
                id: example.id.clone(),
            });
        }
    }
    Ok(())
}

/// Every magic literal must be generalized, and actually removed.
fn validate_generalizations(
    node: &CandidateNode,
    proposal: &Synthesis,
) -> Result<(), SynthesisError> {
    for literal in magic_literals(&node.source) {
        if !proposal
            .generalizations
            .iter()
            .any(|generalization| generalization.hardcoded == literal)
        {
            return Err(SynthesisError::Ungeneralized { literal });
        }
    }
    let module_scan = scan(&proposal.module);
    for generalization in &proposal.generalizations {
        if !is_identifier(&generalization.parameter) {
            return Err(SynthesisError::InvalidParameter {
                parameter: generalization.parameter.clone(),
            });
        }
        let still_there = module_scan.numbers.contains(&generalization.hardcoded)
            || module_scan
                .strings
                .iter()
                .any(|text| text.trim() == generalization.hardcoded);
        if still_there {
            return Err(SynthesisError::NotReplaced {
                literal: generalization.hardcoded.clone(),
            });
        }
    }
    Ok(())
}

/// Every requirement must be pinned, and every third-party import declared.
fn validate_requirements(proposal: &Synthesis) -> Result<(), SynthesisError> {
    for requirement in &proposal.requirements {
        let pinned = requirement
            .split_once("==")
            .is_some_and(|(name, version)| !name.is_empty() && !version.is_empty());
        if !pinned {
            return Err(SynthesisError::UnpinnedRequirement {
                requirement: requirement.clone(),
            });
        }
    }
    for module in imports_of(&proposal.module) {
        if STDLIB.contains(&module.as_str()) {
            continue;
        }
        let declared = proposal.requirements.iter().any(|requirement| {
            requirement
                .split_once("==")
                .is_some_and(|(name, _)| name.replace('-', "_").eq_ignore_ascii_case(&module))
        });
        if !declared {
            return Err(SynthesisError::UndeclaredDependency { module });
        }
    }
    Ok(())
}

/// Every permission must be a capability the manifest parser knows.
fn validate_permissions(proposal: &Synthesis) -> Result<(), SynthesisError> {
    for permission in &proposal.permissions {
        if permission != "network"
            && permission != "subprocess"
            && Grant::parse(permission).is_err()
        {
            return Err(SynthesisError::UnknownPermission {
                permission: permission.clone(),
            });
        }
    }
    Ok(())
}

/// Every skill dependency must be a slug other than the draft itself.
fn validate_dependencies(proposal: &Synthesis) -> Result<(), SynthesisError> {
    for dependency in &proposal.dependencies {
        let parsed = SkillName::parse(dependency).map_err(|reason| SynthesisError::Name {
            name: dependency.clone(),
            reason: reason.to_string(),
        })?;
        if parsed.as_str() == proposal.name.as_str() {
            return Err(SynthesisError::Component {
                code: "SYNTHESIS_SELF_DEPENDENCY",
                message: String::from("a skill cannot depend on itself"),
            });
        }
    }
    Ok(())
}

/// Every fixture name must stay inside the draft's fixtures directory.
fn validate_fixtures(proposal: &Synthesis) -> Result<(), SynthesisError> {
    for fixture in &proposal.fixtures {
        let safe = !fixture.name.is_empty()
            && fixture.name != "."
            && fixture.name != ".."
            && !fixture.name.contains('/')
            && !fixture.name.contains('\\');
        if !safe {
            return Err(SynthesisError::UnsafeFixture {
                name: fixture.name.clone(),
            });
        }
    }
    Ok(())
}

/// The root module of every import in a source.
fn imports_of(source: &str) -> Vec<String> {
    let mut roots: Vec<String> = Vec::new();
    for line in source.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("from ") {
            let module = rest.split_whitespace().next().unwrap_or_default();
            if module.starts_with('.') || module.is_empty() {
                continue;
            }
            let root = module.split('.').next().unwrap_or(module).to_owned();
            if !roots.contains(&root) {
                roots.push(root);
            }
        } else if let Some(rest) = trimmed.strip_prefix("import ") {
            for entry in rest.split(',') {
                let name = entry.split_whitespace().next().unwrap_or_default();
                let root = name.split('.').next().unwrap_or(name).to_owned();
                if !root.is_empty() && !roots.contains(&root) {
                    roots.push(root);
                }
            }
        }
    }
    roots
}

/// Render the draft's `SKILL.toml` from the proposal.
fn render_manifest(
    name: &SkillName,
    proposal: &Synthesis,
    module: &str,
) -> Result<String, SynthesisError> {
    let mut root = Table::new();

    let mut skill = Table::new();
    let _ = skill.insert("name".to_owned(), Value::String(name.as_str().to_owned()));
    let _ = skill.insert("version".to_owned(), Value::String(String::from("0.1.0")));
    let _ = skill.insert(
        "description".to_owned(),
        Value::String(proposal.description.clone()),
    );
    let _ = skill.insert("category".to_owned(), Value::String(String::from("draft")));
    let _ = skill.insert(
        "visibility".to_owned(),
        Value::String(String::from("internal")),
    );
    let _ = skill.insert(
        "activation".to_owned(),
        Value::String(String::from("manual")),
    );
    let _ = skill.insert("instructions".to_owned(), Value::String(String::from(PAGE)));
    if !proposal.dependencies.is_empty() {
        let _ = skill.insert(
            "dependencies".to_owned(),
            Value::Array(
                proposal
                    .dependencies
                    .iter()
                    .map(|dependency| Value::String(dependency.clone()))
                    .collect(),
            ),
        );
    }
    let _ = root.insert("skill".to_owned(), Value::Table(skill));

    let mut python = Table::new();
    let _ = python.insert("module".to_owned(), Value::String(module.to_owned()));
    let _ = python.insert(
        "pure".to_owned(),
        Value::Boolean(proposal.permissions.is_empty()),
    );
    if !proposal.requirements.is_empty() {
        let _ = python.insert(
            "requirements".to_owned(),
            Value::Array(
                proposal
                    .requirements
                    .iter()
                    .map(|requirement| Value::String(requirement.clone()))
                    .collect(),
            ),
        );
    }
    let _ = root.insert("python".to_owned(), Value::Table(python));

    let mut tools = Table::new();
    let mut run = Table::new();
    let _ = run.insert("entry".to_owned(), Value::String(format!("{module}:run")));
    let _ = run.insert(
        "description".to_owned(),
        Value::String(format!("Run {name} on one arguments object.")),
    );
    let _ = tools.insert("run".to_owned(), Value::Table(run));
    let _ = root.insert("tools".to_owned(), Value::Table(tools));

    if !proposal.permissions.is_empty() {
        let mut permissions = Table::new();
        let mut filesystem = Vec::new();
        let mut network = false;
        let mut subprocess = false;
        for permission in &proposal.permissions {
            match permission.as_str() {
                "network" => network = true,
                "subprocess" => subprocess = true,
                other => {
                    if Grant::parse(other).is_ok() {
                        filesystem.push(Value::String(other.to_owned()));
                    }
                }
            }
        }
        if !filesystem.is_empty() {
            let _ = permissions.insert("filesystem".to_owned(), Value::Array(filesystem));
        }
        if network {
            let _ = permissions.insert("network".to_owned(), Value::Boolean(true));
        }
        if subprocess {
            let _ = permissions.insert("subprocess".to_owned(), Value::Boolean(true));
        }
        let _ = root.insert("permissions".to_owned(), Value::Table(permissions));
    }

    toml::to_string(&root).map_err(|error| SynthesisError::Component {
        code: "SYNTHESIS_MANIFEST",
        message: error.to_string(),
    })
}

/// Write one file, creating its parent.
fn write(path: &Path, text: &str) -> Result<(), SynthesisError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|source| SynthesisError::Component {
            code: "SYNTHESIS_WRITE",
            message: format!("cannot create {}: {source}", parent.display()),
        })?;
    }
    fs::write(path, text).map_err(|source| SynthesisError::Component {
        code: "SYNTHESIS_WRITE",
        message: format!("cannot write {}: {source}", path.display()),
    })
}

/// Anything whose answer to "is this clean" the clean room can give.
///
/// [`RoomReport`] is the production answer; a test substitutes a fake so the
/// mapping is proven without an interpreter.
pub trait Verdict {
    /// Whether every test passed and no refusal was recorded.
    fn is_clean(&self) -> bool;
}

impl Verdict for RoomReport {
    fn is_clean(&self) -> bool {
        Self::is_clean(self)
    }
}

/// The test state a clean-room report gives a draft.
///
/// The state is a function of the report and nothing else, so a draft that
/// changed after a green run is `untested` again on the next call rather than
/// carrying a stale flag.
#[must_use]
pub fn test_state<V: Verdict>(report: Option<&V>) -> TestState {
    match report {
        None => TestState::Untested,
        Some(report) if <V as Verdict>::is_clean(report) => TestState::Tested,
        Some(_) => TestState::Failed,
    }
}

/// Run the clean room over a draft's own declaration.
///
/// # Errors
///
/// [`SynthesisError::Component`] when the draft cannot be found, its manifest
/// cannot be parsed, or the clean room cannot run.
pub fn run_clean_room(
    author: &Author,
    name: &str,
    room_root: impl Into<PathBuf>,
) -> Result<RoomReport, SynthesisError> {
    let draft = author.draft(name)?;
    let skill = manifest::parse(draft.manifest(), Layer::Workspace)?;
    cleanroom::run(&skill, room_root).map_err(Into::into)
}

/// Run the clean room and reduce its report to the draft's test state.
///
/// # Errors
///
/// The same refusals as [`run_clean_room`].
pub fn tested(
    author: &Author,
    name: &str,
    room_root: impl Into<PathBuf>,
) -> Result<TestState, SynthesisError> {
    let report = run_clean_room(author, name, room_root)?;
    Ok(test_state(Some(&report)))
}

#[cfg(test)]
#[path = "distill_synthesis_tests.rs"]
mod tests;
