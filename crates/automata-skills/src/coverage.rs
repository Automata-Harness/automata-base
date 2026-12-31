//! Do we have skills for almost all use cases, and how would we know?
//!
//! # The question
//!
//! Reading `skills` under the marker answers "what exists". It cannot answer "what was
//! needed and was not there", because a catalog has no memory of the work that
//! ran without it. The coverage compiler answers that question about
//! documentation - one deterministic status per claim - and this module is the
//! same pattern applied to skills, with the evidence the harness already
//! records.
//!
//! # Four inputs, each one a file
//!
//! | input | where | what it proves |
//! |---|---|---|
//! | the trace set | [`TRACES`] | which tasks ran, and which skill each one named |
//! | the class rules | [`ClassRules::builtin`] | how a task becomes a class |
//! | the catalog | [`Catalog`] (S5.7) | which skills exist, and what their triggers reach |
//! | the trust material | [`Lifecycle`] (S5.5) | whether a skill passed the clean room, and over which bytes |
//!
//! Nothing here is a second registry. The catalog is the one `Catalog` the
//! daemon installs, the clean-room record is the one `Lifecycle` writes, and
//! the class rules are code rather than a file precisely because a rule table
//! that a run could edit would be a decision a run could take.
//!
//! # A class is a deterministic rule over labels and paths
//!
//! [`ClassRules`] is an ordered table, first match wins, and every term is a path
//! prefix, a label or a word. A trace no rule matches is **not guessed at**: it
//! is counted as unclassified and its sessions stay in the denominator, so an
//! unclassified trace can only lower the reported coverage. A model may propose
//! a class (SPEC.md section 4, rung 4); it can never decide one, because this
//! function takes no proposal and the status is computed from the four inputs
//! above.
//!
//! # Five statuses, and `unknown` is the honest one
//!
//! | status | when |
//! |---|---|
//! | [`Status::Covered`] | a skill the class named is installed, its triggers still reach **that class's own** sessions, it passed the clean room when it ships code, and its bytes have not changed since |
//! | [`Status::Stale`] | that skill exists but the code changed since the pass, or its triggers no longer reach the class that used to activate it |
//! | [`Status::Missing`] | the class's sessions named no installed skill |
//! | [`Status::Orphaned`] | an installed skill no observed class names |
//! | [`Status::Unknown`] | too little evidence: fewer than [`MIN_SESSIONS`] sessions, or a skill that ships code and has no clean-room pass to read |
//!
//! A class carries one of four statuses; `orphaned` is the fifth status in the
//! matrix and belongs to an installed skill no class names, never to a class:
//! a class exists because sessions ran, so there is nothing for it to be
//! orphaned from. [`Row`] is therefore the matrix's one row type, and its
//! subject is either a class or a skill.
//!
//! The trigger half of `stale` is **per class**. The reach set is the class's
//! own sessions, never a union over the whole trace set: a skill whose trigger
//! matches one class says nothing about another class that names it, and a
//! global set would let one session cover every class that ever named the
//! skill. `a_skill_that_reaches_one_class_does_not_cover_another` is the
//! fixture that tells the two rules apart.
//!
//! # The target is a number, not a taste
//!
//! [`Coverage::target`] is the share of recorded sessions whose class is
//! `covered`, in per mille so two hosts print the same digits. `stale` and
//! `missing` are named beside it, and the five largest gaps are ranked by
//! session count rather than by severity, because the largest gap is the one
//! worth writing first.
//!
//! # The report is generated, and a drift is a red gate
//!
//! [`Coverage::to_markdown`] and [`Coverage::to_json`] are the report, and
//! [`Coverage::check`] regenerates both in memory and compares them with the
//! committed files byte for byte. The comparison runs inside the workspace
//! test suite, which is a step of `scripts/gates/offline.sh`, so a skill, a
//! rule or a trace that changed without the report being regenerated reds the
//! gate. [`Coverage::write`] is the one way to regenerate them, and the diff is
//! the review.
//!
//! The trace set itself is a snapshot, not a live query: it is exported from
//! the board by [`GENERATOR`], and closing a work item therefore does not
//! redden the gate. Refreshing the snapshot is a coordinator act, and the
//! report names the snapshot's hash so two runs are comparable.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use automata_core::WORKSPACE_MARKER;
use automata_events::json::Json;

use crate::activate::{Activations, Task};
use crate::catalog::Catalog;
use crate::lifecycle::Lifecycle;
use crate::schema::{Activation, Skill};
use crate::trust::{CleanRoom, TrustMaterial};

/// The trace set the report is computed from, repository-relative.
///
/// One JSON object per line, the first line a header. The exporter that writes
/// it is [`GENERATOR`].
pub const TRACES: &str = "docs/_meta/skill-traces.jsonl";

/// The generated Markdown note, repository-relative.
pub const MARKDOWN: &str = "docs/_meta/skill-coverage.md";

/// The generated machine-readable report, repository-relative.
pub const JSON: &str = "docs/_meta/skill-coverage.json";

/// The command that regenerates the trace set and the report.
pub const GENERATOR: &str = "scripts/coord/skill_coverage.py --write";

/// The format marker the report carries.
pub const FORMAT: &str = "automata-skill-coverage 1";

/// The format marker the trace set's header line carries.
pub const TRACES_FORMAT: &str = "automata-skill-coverage-traces 1";

/// How many recorded sessions a class needs before it is judged.
///
/// One session is an anecdote: a single task can name any skill and says
/// nothing about whether the class is covered. A class below this bound is
/// [`Status::Unknown`] and the report says how many sessions it has.
pub const MIN_SESSIONS: u64 = 2;

/// How many gaps the report ranks.
pub const GAP_LIMIT: usize = 5;

/// One recorded session, as the matrix reads it.
///
/// `task` is the prose the session was given, `skills` the skills it named,
/// `paths` the paths it touched and `labels` the registry labels it carried.
/// The fields are the whole of what a rule and a trigger can read: nothing here
/// is inferred, and nothing here is optional except the three lists.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trace {
    id: String,
    task: String,
    skills: Vec<String>,
    paths: Vec<String>,
    labels: Vec<String>,
}

impl Trace {
    /// A session with an id and its prose.
    #[must_use]
    pub fn new(id: impl Into<String>, task: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            task: task.into(),
            skills: Vec::new(),
            paths: Vec::new(),
            labels: Vec::new(),
        }
    }

    /// The same session with the skills it named.
    #[must_use]
    pub fn with_skills<I, S>(mut self, skills: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        self.skills = sorted(skills);
        self
    }

    /// The same session with the paths it touched.
    #[must_use]
    pub fn with_paths<I, S>(mut self, paths: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        self.paths = sorted(paths);
        self
    }

    /// The same session with the labels it carried.
    #[must_use]
    pub fn with_labels<I, S>(mut self, labels: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        self.labels = sorted(labels);
        self
    }

    /// The session's id, which is also its provenance: a board item id.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The prose the session was given.
    #[must_use]
    pub fn task(&self) -> &str {
        &self.task
    }

    /// The skills the session named, sorted and without duplicates.
    #[must_use]
    pub fn skills(&self) -> &[String] {
        &self.skills
    }

    /// The paths the session touched, sorted and without duplicates.
    #[must_use]
    pub fn paths(&self) -> &[String] {
        &self.paths
    }

    /// The labels the session carried, sorted and without duplicates.
    #[must_use]
    pub fn labels(&self) -> &[String] {
        &self.labels
    }

    /// The canonical line this trace renders to, without a newline.
    #[must_use]
    pub fn render(&self) -> String {
        Json::object([
            ("id", Json::text(self.id.as_str())),
            ("task", Json::text(self.task.as_str())),
            ("skills", text_array(&self.skills)),
            ("paths", text_array(&self.paths)),
            ("labels", text_array(&self.labels)),
        ])
        .to_text()
    }

    /// One trace from one line, or the reason it is not one.
    fn parse(line: &str) -> Result<Self, String> {
        let value = Json::parse(line).map_err(|error| error.to_string())?;
        let id = required_text(&value, "id")?;
        let task = required_text(&value, "task")?;
        Ok(Self {
            id,
            task,
            skills: optional_array(&value, "skills")?,
            paths: optional_array(&value, "paths")?,
            labels: optional_array(&value, "labels")?,
        })
    }
}

/// The recorded sessions the matrix reads, in id order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Traces {
    rows: Vec<Trace>,
}

impl Traces {
    /// An empty trace set.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The same set with one more session.
    pub fn push(&mut self, trace: Trace) {
        self.rows.push(trace);
    }

    /// Parse a trace set, header line included.
    ///
    /// # Errors
    ///
    /// [`CoverageError::Parse`] names the line and the reason when the header
    /// is missing or names another format, when a line is not a trace, when the
    /// header's session count disagrees with the number of lines - a truncated
    /// file is refused rather than reported as a smaller board - or when two
    /// traces share an id.
    pub fn parse(text: &str) -> Result<Self, CoverageError> {
        let mut lines = text
            .lines()
            .enumerate()
            .filter(|(_, line)| !line.trim().is_empty());
        let Some((number, header)) = lines.next() else {
            return Err(CoverageError::Parse {
                line: 0,
                detail: "the trace set is empty: it has no header line".to_owned(),
            });
        };
        let header = Json::parse(header).map_err(|error| CoverageError::Parse {
            line: number + 1,
            detail: error.to_string(),
        })?;
        match header.get("format").and_then(Json::as_text) {
            Some(TRACES_FORMAT) => {}
            Some(other) => {
                return Err(CoverageError::Parse {
                    line: number + 1,
                    detail: format!("the header names format `{other}`, not `{TRACES_FORMAT}`"),
                });
            }
            None => {
                return Err(CoverageError::Parse {
                    line: number + 1,
                    detail: format!(
                        "the header line carries no `format`; it must name `{TRACES_FORMAT}`"
                    ),
                });
            }
        }
        let mut rows = Vec::new();
        for (number, line) in lines {
            let trace = Trace::parse(line).map_err(|detail| CoverageError::Parse {
                line: number + 1,
                detail,
            })?;
            rows.push(trace);
        }
        let declared = header.get("sessions").and_then(Json::as_u64);
        if declared != Some(rows.len() as u64) {
            return Err(CoverageError::Parse {
                line: 1,
                detail: format!(
                    "the header declares {declared:?} sessions and the file holds {}",
                    rows.len()
                ),
            });
        }
        rows.sort_by(|left, right| left.id.cmp(&right.id));
        for pair in rows.windows(2) {
            if pair[0].id == pair[1].id {
                return Err(CoverageError::Parse {
                    line: 0,
                    detail: format!("`{}` is recorded twice", pair[0].id),
                });
            }
        }
        Ok(Self { rows })
    }

    /// The sessions, in id order.
    #[must_use]
    pub fn rows(&self) -> &[Trace] {
        &self.rows
    }

    /// How many sessions the set holds.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.rows.len()
    }

    /// Whether the set holds no session at all.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// The canonical file, header included, ending with a newline.
    #[must_use]
    pub fn render(&self) -> String {
        let mut rows = self.rows.clone();
        rows.sort_by(|left, right| left.id.cmp(&right.id));
        let mut text = Json::object([
            ("format", Json::text(TRACES_FORMAT)),
            ("sessions", Json::int(rows.len() as u64)),
        ])
        .to_text();
        text.push('\n');
        for trace in &rows {
            text.push_str(&trace.render());
            text.push('\n');
        }
        text
    }

    /// The content hash of the canonical file.
    #[must_use]
    pub fn hash(&self) -> String {
        blake3::hash(self.render().as_bytes()).to_hex().to_string()
    }
}

/// One class rule: a class name and the terms that select it.
///
/// A rule matches when **any** term matches: a trace path starts with one of
/// its path prefixes, or a trace label equals one of its labels, or one of its
/// words is a whole word of the trace's prose. The table is ordered and the
/// first match wins, so a rule's position is its priority.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClassRule {
    class: String,
    paths: Vec<String>,
    labels: Vec<String>,
    words: Vec<String>,
}

impl ClassRule {
    /// A rule for one class, matching nothing until a term is added.
    #[must_use]
    pub fn new(class: impl Into<String>) -> Self {
        Self {
            class: class.into(),
            paths: Vec::new(),
            labels: Vec::new(),
            words: Vec::new(),
        }
    }

    /// The same rule with path prefixes.
    #[must_use]
    pub fn with_paths<I, S>(mut self, paths: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        self.paths = sorted(paths);
        self
    }

    /// The same rule with labels.
    #[must_use]
    pub fn with_labels<I, S>(mut self, labels: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        self.labels = sorted(labels);
        self
    }

    /// The same rule with words.
    #[must_use]
    pub fn with_words<I, S>(mut self, words: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        self.words = sorted(words);
        self
    }

    /// The class this rule selects.
    #[must_use]
    pub fn class(&self) -> &str {
        &self.class
    }

    /// Whether this rule selects `trace`.
    #[must_use]
    pub fn matches(&self, trace: &Trace) -> bool {
        let by_path = self.paths.iter().any(|prefix| {
            trace
                .paths
                .iter()
                .any(|path| path == prefix || path.starts_with(prefix))
        });
        if by_path {
            return true;
        }
        let by_label = self
            .labels
            .iter()
            .any(|label| trace.labels.iter().any(|carried| carried == label));
        if by_label {
            return true;
        }
        if self.words.is_empty() {
            return false;
        }
        let words = words_of(trace.task());
        self.words.iter().any(|word| words.contains(word))
    }

    /// The canonical form of the rule, for the table hash.
    fn render(&self) -> Json {
        Json::object([
            ("class", Json::text(self.class.as_str())),
            ("paths", text_array(&self.paths)),
            ("labels", text_array(&self.labels)),
            ("words", text_array(&self.words)),
        ])
    }
}

/// The areas this repository's classes are drawn from, most specific first.
const AREAS: [(&str, &[&str]); 13] = [
    (
        "human surface",
        &[
            "crates/automata-tui/",
            "crates/automata-tui-demo/",
            "crates/automata-cli/",
            "crates/automata-canvas/",
            "crates/automata-questions/",
        ],
    ),
    (
        "daemon and protocol",
        &[
            "crates/automata-daemon/",
            "crates/automata-client/",
            "crates/automata-proto/",
            "crates/automata-bridge/",
            "crates/automata-mcp/",
            "crates/automata-session/",
        ],
    ),
    (
        "kernel and sandbox",
        &[
            "crates/automata-kernel/",
            "crates/automata-sandbox/",
            "crates/automata-sandbox-exec/",
            "crates/automata-tools/",
            "crates/automata-shell/",
            "crates/automata-wasm/",
            "crates/automata-addons/",
        ],
    ),
    (
        "knowledge and graph",
        &[
            "crates/automata-knowledge/",
            "crates/automata-graph/",
            "crates/automata-index/",
            "crates/automata-extract/",
            "crates/automata-labels/",
            "crates/automata-coverage/",
            "crates/automata-vault/",
            "crates/automata-docs/",
            "crates/automata-scip/",
            "crates/automata-resolve/",
            "crates/automata-embed/",
            "crates/automata-research/",
            "crates/automata-lsp/",
        ],
    ),
    (
        "skills and instructions",
        &[
            "crates/automata-skills/",
            "crates/automata-instructions/",
            "crates/automata-roles/",
            "crates/automata-delegates/",
            "prompts/",
            "skills/",
        ],
    ),
    (
        "orchestration",
        &[
            "crates/automata-orchestrator/",
            "crates/automata-plan/",
            "crates/automata-scheduler/",
            "crates/automata-coord/",
            "crates/automata-merge/",
            "crates/automata-agent/",
            "crates/automata-routing/",
        ],
    ),
    (
        "model and context",
        &[
            "crates/automata-provider/",
            "crates/automata-net/",
            "crates/automata-context/",
            "crates/automata-secrets/",
            "crates/automata-telemetry/",
            "crates/automata-bench/",
            "crates/automata-evals/",
        ],
    ),
    (
        "state and policy",
        &[
            "crates/automata-store/",
            "crates/automata-events/",
            "crates/automata-decide/",
            "crates/automata-policy/",
            "crates/automata-config/",
            "crates/automata-permissions/",
            "crates/automata-budget/",
            "crates/automata-workspace/",
            "crates/automata-git/",
            "crates/automata-core/",
            "crates/automata-errors/",
            "crates/automata-testkit/",
        ],
    ),
    ("coordinator and gates", &["scripts/"]),
    ("docs and records", &["docs/"]),
    ("python runtime", &["python/"]),
    (
        "harness configuration",
        &[
            ".opencode/",
            "AGENTS.md",
            "CLAUDE.md",
            "THIRD_PARTY_NOTICES.md",
            "pyproject.toml",
        ],
    ),
    (
        "build and census",
        &[
            "Cargo.toml",
            "Cargo.lock",
            "benches/",
            "scripts/scaffold.py",
        ],
    ),
];

/// The ordered class rules: first match wins.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClassRules {
    rules: Vec<ClassRule>,
}

impl ClassRules {
    /// A table in the order given; the order is the priority.
    #[must_use]
    pub const fn new(rules: Vec<ClassRule>) -> Self {
        Self { rules }
    }

    /// The table this repository's report is computed with.
    ///
    /// Every class is an area of the tree, because the trace set's paths are
    /// the one pattern the board records for a session's work. The order runs
    /// from the most specific area to the least: a trace that touched the TUI
    /// and the CLI is a surface task, and a trace that touched a crate and
    /// `Cargo.toml` is a crate task. A crate no area names is not guessed at;
    /// its sessions are unclassified and count against the target.
    #[must_use]
    pub fn builtin() -> Self {
        let mut rules: Vec<ClassRule> = AREAS
            .iter()
            .map(|(class, paths)| ClassRule::new(*class).with_paths(paths.iter().copied()))
            .collect();
        // The marker's own subtrees are not in `AREAS`: a `const` cannot
        // concatenate [`WORKSPACE_MARKER`] with a suffix, so they are added
        // here, to the class each one already names.
        for (class, tails) in [
            ("skills and instructions", &["skills/"][..]),
            ("docs and records", &["records/", "vault/", "todo/"][..]),
            ("harness configuration", &[""][..]),
        ] {
            let (Some(index), Some((_, base))) = (
                rules.iter().position(|rule| rule.class() == class),
                AREAS.iter().find(|(name, _)| *name == class),
            ) else {
                continue;
            };
            let mut paths: Vec<String> = base.iter().map(|path| (*path).to_owned()).collect();
            paths.extend(
                tails
                    .iter()
                    .map(|tail| format!("{WORKSPACE_MARKER}/{tail}")),
            );
            rules[index] = ClassRule::new(class).with_paths(paths);
        }
        Self::new(rules)
    }

    /// The rules, in priority order.
    #[must_use]
    pub fn rules(&self) -> &[ClassRule] {
        &self.rules
    }

    /// The class `trace` belongs to, or `None` when no rule selects it.
    #[must_use]
    pub fn classify<'a>(&'a self, trace: &Trace) -> Option<&'a str> {
        self.rules
            .iter()
            .find(|rule| rule.matches(trace))
            .map(ClassRule::class)
    }

    /// The content hash of the table, order included.
    #[must_use]
    pub fn hash(&self) -> String {
        let table = Json::Array(self.rules.iter().map(ClassRule::render).collect());
        blake3::hash(table.to_text().as_bytes())
            .to_hex()
            .to_string()
    }
}

/// What the harness knows about one installed skill's material.
///
/// The clean-room verdict and the recorded content digest come from the trust
/// material S5.5 writes; the current digest is computed from the skill's files
/// now. A skill with no material is [`CleanRoom::NotRun`] with no recorded
/// digest, which is evidence about the record, not a failure of the skill.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Evidence {
    name: String,
    python: bool,
    manual: bool,
    clean_room: CleanRoom,
    recorded: Option<String>,
    current: String,
}

impl Evidence {
    /// The evidence for one skill and the trust material recorded for it.
    ///
    /// # Errors
    ///
    /// [`CoverageError::Material`] when the skill's directory cannot be hashed,
    /// which is the same refusal [`TrustMaterial::of`] makes: a symlink or an
    /// unreadable file is not material this matrix may call current.
    pub fn of(skill: &Skill, material: Option<&TrustMaterial>) -> Result<Self, CoverageError> {
        let current = TrustMaterial::of(skill).map_err(|error| CoverageError::Material {
            skill: skill.name().as_str().to_owned(),
            detail: error.to_string(),
        })?;
        Ok(Self {
            name: skill.name().as_str().to_owned(),
            python: skill.python().is_some(),
            manual: skill.activation() == Activation::Manual,
            clean_room: material.map_or(CleanRoom::NotRun, |record| record.clean_room().clone()),
            recorded: material.map(|record| content_digest(record.files())),
            current: content_digest(current.files()),
        })
    }

    /// The evidence for every installed skill, read from `root`.
    ///
    /// # Errors
    ///
    /// [`CoverageError::Lifecycle`] when the lifecycle journal cannot be
    /// replayed and [`CoverageError::Material`] when a skill's directory cannot
    /// be hashed.
    pub fn read(root: &Path, catalog: &Catalog) -> Result<Vec<Self>, CoverageError> {
        let lifecycle =
            Lifecycle::open(root).map_err(|error| CoverageError::Lifecycle(error.to_string()))?;
        let mut rows = Vec::new();
        for skill in catalog.list() {
            let material = lifecycle
                .material(skill.name().as_str())
                .map_err(|error| CoverageError::Lifecycle(error.to_string()))?;
            rows.push(Self::of(skill, material.as_ref())?);
        }
        Ok(rows)
    }

    /// The skill's name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The recorded content digest, when a clean-room pass recorded one.
    #[must_use]
    pub fn recorded(&self) -> Option<&str> {
        self.recorded.as_deref()
    }

    /// The content digest of the skill's files now.
    #[must_use]
    pub fn current(&self) -> &str {
        &self.current
    }

    /// The verdict this evidence supports, given whether the skill's triggers
    /// still reach any recorded session's prose.
    #[must_use]
    pub fn verdict(&self, reach: TriggerReach) -> SkillVerdict {
        let reason = if self.python && !self.clean_room.is_passed() {
            VerdictReason::NoCleanRoom
        } else if self
            .recorded
            .as_ref()
            .is_some_and(|recorded| recorded != &self.current)
        {
            VerdictReason::MaterialChanged
        } else if !self.manual && matches!(reach, TriggerReach::Drifted) {
            VerdictReason::TriggerDrifted
        } else {
            VerdictReason::Proven
        };
        SkillVerdict {
            name: self.name.clone(),
            status: reason.status(),
            reason,
        }
    }
}

/// Whether a skill's triggers still reach a recorded session.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum TriggerReach {
    /// No recorded session reaches the skill.
    Drifted,
    /// At least one recorded session reaches the skill.
    Reached,
}

/// One class's status in the matrix.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Status {
    /// The class's sessions named no installed skill.
    Missing,
    /// A skill exists but the code changed since the pass, or the trigger
    /// drifted away from the class.
    Stale,
    /// Too little evidence to judge.
    Unknown,
    /// A skill exists, reaches the class and passed the clean room.
    Covered,
    /// An installed skill no observed class names.
    Orphaned,
}

impl Status {
    /// The word the report uses.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Stale => "stale",
            Self::Unknown => "unknown",
            Self::Covered => "covered",
            Self::Orphaned => "orphaned",
        }
    }

    /// How bad the status is; the smallest is the worst.
    ///
    /// The order is the one the report relies on when a class names several
    /// skills: the class is as good as its worst skill. `orphaned` never
    /// competes here, because it is a status of a skill no class named.
    #[must_use]
    pub const fn rank(self) -> u8 {
        match self {
            Self::Missing => 0,
            Self::Stale => 1,
            Self::Unknown => 2,
            Self::Covered => 3,
            Self::Orphaned => 4,
        }
    }
}

/// Why a status was reached.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VerdictReason {
    /// A skill exists, reaches the class and passed the clean room.
    Proven,
    /// The class's sessions named no installed skill.
    NoSkill,
    /// Fewer than [`MIN_SESSIONS`] sessions were recorded.
    TooFewSessions,
    /// The skill ships code and has no clean-room pass.
    NoCleanRoom,
    /// The skill's files changed since the pass recorded a digest.
    MaterialChanged,
    /// The skill's triggers no longer reach the class's prose.
    TriggerDrifted,
}

impl VerdictReason {
    /// The sentence the report uses.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Proven => "proven",
            Self::NoSkill => "no installed skill was named",
            Self::TooFewSessions => "too few recorded sessions",
            Self::NoCleanRoom => "ships code and has no clean-room pass",
            Self::MaterialChanged => "material changed since the clean-room pass",
            Self::TriggerDrifted => "trigger no longer reaches the class",
        }
    }

    /// The status this reason supports.
    #[must_use]
    pub const fn status(self) -> Status {
        match self {
            Self::Proven => Status::Covered,
            Self::MaterialChanged | Self::TriggerDrifted => Status::Stale,
            Self::NoSkill => Status::Missing,
            Self::TooFewSessions | Self::NoCleanRoom => Status::Unknown,
        }
    }
}

/// One skill's verdict inside a class.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillVerdict {
    name: String,
    status: Status,
    reason: VerdictReason,
}

impl SkillVerdict {
    /// The skill.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Its status.
    #[must_use]
    pub const fn status(&self) -> Status {
        self.status
    }

    /// Why it has that status.
    #[must_use]
    pub const fn reason(&self) -> VerdictReason {
        self.reason
    }
}

/// One row of the matrix: a class, or a skill no class names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Row<'a> {
    /// A class of recorded sessions.
    Class(&'a ClassRow),
    /// An installed skill no recorded class names.
    Skill(&'a Orphan),
}

impl Row<'_> {
    /// The row's status.
    #[must_use]
    pub const fn status(&self) -> Status {
        match self {
            Self::Class(class) => class.status,
            Self::Skill(orphan) => orphan.status,
        }
    }

    /// The row's session count; an orphaned skill has none.
    #[must_use]
    pub const fn sessions(&self) -> u64 {
        match self {
            Self::Class(class) => class.sessions,
            Self::Skill(_) => 0,
        }
    }
}

/// One class of recorded sessions and its status.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClassRow {
    class: String,
    sessions: u64,
    status: Status,
    reason: VerdictReason,
    skills: Vec<SkillVerdict>,
    uninstalled: Vec<String>,
}

impl ClassRow {
    /// The class name the rule table gave it.
    #[must_use]
    pub fn class(&self) -> &str {
        &self.class
    }

    /// How many recorded sessions the class holds.
    #[must_use]
    pub const fn sessions(&self) -> u64 {
        self.sessions
    }

    /// The class's status.
    #[must_use]
    pub const fn status(&self) -> Status {
        self.status
    }

    /// Why the class has that status.
    #[must_use]
    pub const fn reason(&self) -> VerdictReason {
        self.reason
    }

    /// The verdict for each installed skill the class named.
    #[must_use]
    pub fn skills(&self) -> &[SkillVerdict] {
        &self.skills
    }

    /// The skill names the class named that are not installed.
    ///
    /// A name here is a session that asked for a skill this tree does not
    /// have, which is the `missing` case even when another name in the same
    /// class was installed.
    #[must_use]
    pub fn uninstalled(&self) -> &[String] {
        &self.uninstalled
    }

    /// The row as the machine-readable report spells it.
    #[must_use]
    pub fn json(&self) -> Json {
        Json::object([
            ("class", Json::text(self.class.as_str())),
            ("sessions", Json::int(self.sessions)),
            ("status", Json::text(self.status.as_str())),
            ("reason", Json::text(self.reason.as_str())),
            (
                "skills",
                Json::Array(
                    self.skills
                        .iter()
                        .map(|verdict| {
                            Json::object([
                                ("name", Json::text(verdict.name.as_str())),
                                ("status", Json::text(verdict.status.as_str())),
                                ("reason", Json::text(verdict.reason.as_str())),
                            ])
                        })
                        .collect::<Vec<_>>(),
                ),
            ),
            ("uninstalled", text_array(&self.uninstalled)),
        ])
    }
}

/// An installed skill no observed class names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Orphan {
    skill: String,
    category: String,
    status: Status,
}

impl Orphan {
    /// The skill.
    #[must_use]
    pub fn skill(&self) -> &str {
        &self.skill
    }

    /// The category its declaration names.
    #[must_use]
    pub fn category(&self) -> &str {
        &self.category
    }

    /// Its status, which is always [`Status::Orphaned`].
    #[must_use]
    pub const fn status(&self) -> Status {
        self.status
    }
}

/// The share of recorded sessions whose class is covered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CoverageTarget {
    /// Sessions in a class whose status is [`Status::Covered`].
    pub covered: u64,
    /// Every recorded session, unclassified ones included.
    pub total: u64,
}

impl CoverageTarget {
    /// The share in per mille, floored, so two hosts print the same digits.
    #[must_use]
    pub const fn permille(&self) -> u64 {
        if self.total == 0 {
            return 0;
        }
        self.covered.saturating_mul(1000) / self.total
    }

    /// The share as the report prints it, one decimal place.
    #[must_use]
    pub fn percent(&self) -> String {
        let permille = self.permille();
        format!("{}.{}%", permille / 10, permille % 10)
    }
}

/// The matrix: every class, every orphaned skill, and the target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Coverage {
    sessions: u64,
    range: String,
    traces_hash: String,
    rules_hash: String,
    skill_count: u64,
    code_skills: u64,
    classes: Vec<ClassRow>,
    orphans: Vec<Orphan>,
    unclassified: u64,
}

impl Coverage {
    /// Compile the matrix from the four inputs.
    ///
    /// A class is judged only at [`MIN_SESSIONS`] or above. A skill the class
    /// names that is not installed is recorded in [`ClassRow::uninstalled`] and
    /// never guessed at. A skill with no [`Evidence`] row is [`Status::Unknown`]
    /// with [`VerdictReason::NoCleanRoom`]: a skill the matrix was told nothing about
    /// is a skill nothing proves.
    #[must_use]
    pub fn compile(
        catalog: &Catalog,
        traces: &Traces,
        rules: &ClassRules,
        evidence: &[Evidence],
    ) -> Self {
        let by_name: BTreeMap<&str, &Evidence> = evidence
            .iter()
            .map(|row| (row.name.as_str(), row))
            .collect();
        let mut groups: BTreeMap<String, Vec<&Trace>> = BTreeMap::new();
        let mut unclassified = 0_u64;
        for trace in traces.rows() {
            match rules.classify(trace) {
                Some(class) => groups.entry(class.to_owned()).or_default().push(trace),
                None => unclassified += 1,
            }
        }
        let mut classes: Vec<ClassRow> = groups
            .iter()
            .map(|(class, group)| class_row(class, group, catalog, &by_name))
            .collect();
        classes.sort_by(|left, right| {
            right
                .sessions
                .cmp(&left.sessions)
                .then_with(|| left.class.cmp(&right.class))
        });
        let named: BTreeSet<&str> = traces
            .rows()
            .iter()
            .flat_map(|trace| trace.skills.iter().map(String::as_str))
            .collect();
        let mut orphans: Vec<Orphan> = catalog
            .list()
            .into_iter()
            .filter(|skill| !named.contains(skill.name().as_str()))
            .map(|skill| Orphan {
                skill: skill.name().as_str().to_owned(),
                category: skill.category().to_owned(),
                status: Status::Orphaned,
            })
            .collect();
        orphans.sort_by(|left, right| left.skill.cmp(&right.skill));
        Self {
            sessions: traces.len() as u64,
            range: snapshot_range(traces),
            traces_hash: traces.hash(),
            rules_hash: rules.hash(),
            skill_count: catalog.len() as u64,
            code_skills: evidence.iter().filter(|row| row.python).count() as u64,
            classes,
            orphans,
            unclassified,
        }
    }

    /// The class rows, largest first.
    #[must_use]
    pub fn classes(&self) -> &[ClassRow] {
        &self.classes
    }

    /// The orphaned skills, in name order.
    #[must_use]
    pub fn orphans(&self) -> &[Orphan] {
        &self.orphans
    }

    /// How many recorded sessions no rule classified.
    #[must_use]
    pub const fn unclassified(&self) -> u64 {
        self.unclassified
    }

    /// How many sessions the trace set holds.
    #[must_use]
    pub const fn sessions(&self) -> u64 {
        self.sessions
    }

    /// The board range the snapshot covers: its first and last session id.
    ///
    /// A snapshot is not a live query, so the reader has to be told which part
    /// of the board it answers for. Two ids are enough to place it, and they
    /// are the board's own names rather than a date the exporter would have to
    /// invent.
    #[must_use]
    pub fn snapshot_range(&self) -> &str {
        &self.range
    }

    /// How many installed skills ship Python, and so need a clean-room pass.
    #[must_use]
    pub const fn code_skills(&self) -> u64 {
        self.code_skills
    }

    /// The trace set's content hash.
    #[must_use]
    pub fn traces_hash(&self) -> &str {
        &self.traces_hash
    }

    /// The rule table's content hash.
    #[must_use]
    pub fn rules_hash(&self) -> &str {
        &self.rules_hash
    }

    /// The class table's content hash: every class, its count and its status.
    ///
    /// Two runs that agree on this hash have the same classes over the same
    /// counts with the same statuses, which is what makes a later run
    /// comparable without diffing the report.
    #[must_use]
    pub fn table_hash(&self) -> String {
        let table = Json::Array(self.classes.iter().map(ClassRow::json).collect());
        blake3::hash(table.to_text().as_bytes())
            .to_hex()
            .to_string()
    }

    /// Every row of the matrix: the classes, then the orphaned skills.
    #[must_use]
    pub fn rows(&self) -> Vec<Row<'_>> {
        let mut rows: Vec<Row<'_>> = self.classes.iter().map(Row::Class).collect();
        rows.extend(self.orphans.iter().map(Row::Skill));
        rows
    }

    /// The share of sessions whose class is covered.
    #[must_use]
    pub fn target(&self) -> CoverageTarget {
        CoverageTarget {
            covered: self
                .classes
                .iter()
                .filter(|class| class.status == Status::Covered)
                .map(|class| class.sessions)
                .sum(),
            total: self.sessions,
        }
    }

    /// The largest gaps, by session count, at most [`GAP_LIMIT`].
    ///
    /// A gap is a class that is not covered, `unknown` included: a class the
    /// matrix cannot judge is a class it cannot claim.
    #[must_use]
    pub fn gaps(&self) -> Vec<&ClassRow> {
        let mut gaps: Vec<&ClassRow> = self
            .classes
            .iter()
            .filter(|class| class.status != Status::Covered)
            .collect();
        gaps.sort_by(|left, right| {
            right
                .sessions
                .cmp(&left.sessions)
                .then_with(|| left.class.cmp(&right.class))
        });
        gaps.truncate(GAP_LIMIT);
        gaps
    }

    /// The classes with a status, for the report's "listed" half.
    #[must_use]
    pub fn with_status(&self, status: Status) -> Vec<&ClassRow> {
        self.classes
            .iter()
            .filter(|class| class.status == status)
            .collect()
    }

    /// The machine-readable report, ending with a newline.
    #[must_use]
    pub fn to_json(&self) -> String {
        let mut text = self.json().to_text();
        text.push('\n');
        text
    }

    /// The report as one JSON value.
    #[must_use]
    pub fn json(&self) -> Json {
        let target = self.target();
        Json::object([
            ("format", Json::text(FORMAT)),
            ("generator", Json::text(GENERATOR)),
            ("sessions", Json::int(self.sessions)),
            ("snapshot_range", Json::text(self.range.as_str())),
            ("trace_hash", Json::text(self.traces_hash.as_str())),
            ("rules_hash", Json::text(self.rules_hash.as_str())),
            ("table_hash", Json::text(self.table_hash())),
            ("skills", Json::int(self.skill_count)),
            ("code_skills", Json::int(self.code_skills)),
            ("unclassified", Json::int(self.unclassified)),
            (
                "target",
                Json::object([
                    ("covered_sessions", Json::int(target.covered)),
                    ("total_sessions", Json::int(target.total)),
                    ("permille", Json::int(target.permille())),
                ]),
            ),
            (
                "classes",
                Json::Array(self.classes.iter().map(ClassRow::json).collect::<Vec<_>>()),
            ),
            (
                "gaps",
                Json::Array(
                    self.gaps()
                        .iter()
                        .map(|class| {
                            Json::object([
                                ("class", Json::text(class.class.as_str())),
                                ("sessions", Json::int(class.sessions)),
                                ("status", Json::text(class.status.as_str())),
                            ])
                        })
                        .collect::<Vec<_>>(),
                ),
            ),
            (
                "orphaned",
                Json::Array(
                    self.orphans
                        .iter()
                        .map(|orphan| {
                            Json::object([
                                ("skill", Json::text(orphan.skill.as_str())),
                                ("category", Json::text(orphan.category.as_str())),
                            ])
                        })
                        .collect::<Vec<_>>(),
                ),
            ),
        ])
    }

    /// The generated Markdown note.
    #[must_use]
    pub fn to_markdown(&self) -> String {
        let mut text = String::new();
        let _ = writeln!(
            text,
            "<!-- generated by `{GENERATOR}`; do not edit: a drift reds the gate -->"
        );
        text.push_str("# Skill coverage\n\n");
        text.push_str(
            "Do we have skills for almost all use cases? This note is the answer the\n\
             harness can compute. Every class of recorded work gets one status, derived\n\
             from the catalog, the clean-room record and the class rules, and never from\n\
             a model's opinion.\n\n",
        );
        self.markdown_inputs(&mut text);
        self.markdown_target(&mut text);
        self.markdown_drifted(&mut text);
        self.markdown_classes(&mut text);
        self.markdown_gaps(&mut text);
        self.markdown_orphans(&mut text);
        text
    }

    /// The report's input table: what the matrix was computed from.
    fn markdown_inputs(&self, text: &mut String) {
        text.push_str("| input | value |\n|---|---|\n");
        let _ = writeln!(text, "| recorded sessions | {} |", self.sessions);
        let _ = writeln!(text, "| snapshot range | `{}` |", self.range);
        let _ = writeln!(text, "| trace hash | `{}` |", self.traces_hash);
        let _ = writeln!(text, "| rules hash | `{}` |", self.rules_hash);
        let _ = writeln!(text, "| class table hash | `{}` |", self.table_hash());
        let _ = writeln!(text, "| installed skills | {} |", self.skill_count);
        let _ = writeln!(text, "| skills that ship code | {} |", self.code_skills);
        let _ = writeln!(text, "| unclassified sessions | {} |", self.unclassified);
    }

    /// The report's target: the number, and the classes behind it.
    fn markdown_target(&self, text: &mut String) {
        let target = self.target();
        text.push_str("\n## The target\n\n");
        text.push_str(
            "A class carries one of four statuses - `covered`, `stale`, `missing`,\n\
             `unknown` - and `orphaned` is the fifth status in the matrix and belongs to\n\
             an installed skill no class names, not to a class: a class exists because\n\
             sessions ran, so there is nothing for it to be orphaned from.\n\n",
        );
        text.push_str(
            "A skill is `covered` when the sessions of **that class** named it, it is\n\
             installed, its declaration still reaches those same sessions, and its code\n\
             passed the clean room and has not changed since. The reach check is per\n\
             class: a skill whose trigger matches one class says nothing about another\n\
             class that names it. The evidence is a work item's `skills:` field, so a use\n\
             case nobody named is invisible here rather than counted.\n\n",
        );
        let _ = writeln!(
            text,
            "**{}** of recorded sessions belong to a class whose skills are `covered`\n\
             ({} of {}).",
            target.percent(),
            target.covered,
            target.total
        );
        for status in [Status::Stale, Status::Missing, Status::Unknown] {
            let classes = self.with_status(status);
            let _ = write!(text, "\n`{}`: ", status.as_str());
            if classes.is_empty() {
                text.push_str("none.");
            } else {
                let listed = classes
                    .iter()
                    .map(|class| format!("`{}` ({} sessions)", class.class, class.sessions))
                    .collect::<Vec<_>>()
                    .join(", ");
                let _ = write!(text, "{listed}.");
            }
        }
        if self.unclassified > 0 {
            let _ = write!(
                text,
                "\n\n{} recorded sessions matched no class rule; they are `unknown` and\n\
                 count against the target.",
                self.unclassified
            );
        }
        text.push_str("\n\n");
        if self.code_skills == 0 {
            text.push_str(
                "The `stale` status has two halves and this tree can only test one of them\n\
                 today. The material half compares a skill's files with the digest its\n\
                 clean-room pass recorded, and no shipped skill ships code\n\
                 (`skills that ship code | 0`), so there is no trust record to compare\n\
                 against and every `stale` here is the trigger half.\n",
            );
        } else {
            let _ = write!(
                text,
                "The `stale` status has two halves: the trigger half, above, and the\n\
                 material half, which compares a skill's files with the digest its\n\
                 clean-room pass recorded. {} of {} installed skills ship code and so can\n\
                 reach the second half.\n",
                self.code_skills, self.skill_count
            );
        }
    }

    /// The skills behind every class that is not `covered`.
    ///
    /// A class status is a summary, and a summary nobody can act on is a score.
    /// This is the list that says which declaration to reword: one row per
    /// skill that did not reach `covered`, with the class that named it.
    fn markdown_drifted(&self, text: &mut String) {
        text.push_str("\n## The drifted skills\n\n");
        let rows: Vec<(&ClassRow, &SkillVerdict)> = self
            .classes
            .iter()
            .flat_map(|class| {
                class
                    .skills
                    .iter()
                    .filter(|verdict| verdict.status != Status::Covered)
                    .map(move |verdict| (class, verdict))
            })
            .collect();
        if rows.is_empty() {
            text.push_str("Every skill a class named is `covered`.\n");
            return;
        }
        text.push_str("| class | skill | status | why |\n|---|---|---|---|\n");
        for (class, verdict) in rows {
            let _ = writeln!(
                text,
                "| {} | {} | `{}` | {} |",
                class.class,
                verdict.name,
                verdict.status.as_str(),
                verdict.reason.as_str()
            );
        }
    }

    /// The report's class table.
    fn markdown_classes(&self, text: &mut String) {
        text.push_str("\n\n## Classes\n\n| class | sessions | status | why |\n|---|---|---|---|\n");
        for class in &self.classes {
            let _ = writeln!(
                text,
                "| {} | {} | `{}` | {} |",
                class.class,
                class.sessions,
                class.status.as_str(),
                class.reason.as_str()
            );
        }
    }

    /// The five largest gaps, ranked by session count.
    fn markdown_gaps(&self, text: &mut String) {
        text.push_str("\n## The largest gaps\n\n");
        let gaps = self.gaps();
        if gaps.is_empty() {
            text.push_str("Every class is `covered`.\n");
            return;
        }
        text.push_str("| rank | class | sessions | status | why |\n|---|---|---|---|---|\n");
        for (rank, class) in gaps.iter().enumerate() {
            let _ = writeln!(
                text,
                "| {} | {} | {} | `{}` | {} |",
                rank + 1,
                class.class,
                class.sessions,
                class.status.as_str(),
                class.reason.as_str()
            );
        }
    }

    /// The skills no recorded class names.
    fn markdown_orphans(&self, text: &mut String) {
        text.push_str("\n## Orphaned skills\n\n");
        if self.orphans.is_empty() {
            text.push_str("Every installed skill is named by a recorded class.\n");
            return;
        }
        let _ = writeln!(
            text,
            "{} installed skills are named by no recorded class. The evidence is a\n\
             work item's `skills:` field, so a skill loaded without being named is\n\
             invisible here rather than covered.\n",
            self.orphans.len()
        );
        text.push_str("| skill | category |\n|---|---|\n");
        for orphan in &self.orphans {
            let _ = writeln!(text, "| {} | {} |", orphan.skill, orphan.category);
        }
    }

    /// Compare the report in memory with the committed files under `root`.
    ///
    /// # Errors
    ///
    /// [`CoverageError::Read`] when a file is missing or unreadable and
    /// [`CoverageError::Drift`] naming the file, the line and the two values
    /// when a file is not what this matrix renders.
    pub fn check(&self, root: &Path) -> Result<(), CoverageError> {
        for (relative, expected) in [(MARKDOWN, self.to_markdown()), (JSON, self.to_json())] {
            let path = root.join(relative);
            let actual = fs::read_to_string(&path).map_err(|error| CoverageError::Read {
                path: path.clone(),
                detail: error.to_string(),
            })?;
            if actual != expected {
                return Err(CoverageError::Drift {
                    path,
                    detail: first_difference(&actual, &expected),
                });
            }
        }
        Ok(())
    }

    /// Write the report under `root`, leaving an identical file untouched.
    ///
    /// # Errors
    ///
    /// [`CoverageError::Write`] when a directory or a file cannot be written.
    pub fn write(&self, root: &Path) -> Result<(), CoverageError> {
        for (relative, expected) in [(MARKDOWN, self.to_markdown()), (JSON, self.to_json())] {
            let path = root.join(relative);
            if fs::read_to_string(&path).is_ok_and(|actual| actual == expected) {
                continue;
            }
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).map_err(|error| CoverageError::Write {
                    path: parent.to_path_buf(),
                    detail: error.to_string(),
                })?;
            }
            fs::write(&path, expected).map_err(|error| CoverageError::Write {
                path: path.clone(),
                detail: error.to_string(),
            })?;
        }
        Ok(())
    }
}

/// Why the matrix could not be computed or checked.
#[derive(Debug)]
pub enum CoverageError {
    /// A trace line is not a trace.
    Parse {
        /// The 1-based line, or 0 when the whole file is the problem.
        line: usize,
        /// What is wrong with it.
        detail: String,
    },
    /// The committed report is not what the inputs render.
    Drift {
        /// The file that differs.
        path: PathBuf,
        /// The first difference, as line numbers and values.
        detail: String,
    },
    /// A report file is missing or unreadable.
    Read {
        /// The file.
        path: PathBuf,
        /// The operating system's reason.
        detail: String,
    },
    /// A report file cannot be written.
    Write {
        /// The path that could not be written.
        path: PathBuf,
        /// The operating system's reason.
        detail: String,
    },
    /// A skill's material cannot be hashed.
    Material {
        /// The skill.
        skill: String,
        /// What [`TrustMaterial::of`] refused.
        detail: String,
    },
    /// The lifecycle journal cannot be replayed.
    Lifecycle(String),
}

impl fmt::Display for CoverageError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Parse { line, detail } if *line > 0 => {
                write!(formatter, "line {line}: {detail}")
            }
            Self::Parse { detail, .. } => write!(formatter, "{detail}"),
            Self::Drift { path, detail } => write!(
                formatter,
                "{} is not what the inputs render: {detail}; run `{GENERATOR}` and review the diff",
                path.display()
            ),
            Self::Read { path, detail } | Self::Write { path, detail } => {
                write!(formatter, "{}: {detail}", path.display())
            }
            Self::Material { skill, detail } => {
                write!(formatter, "`{skill}` cannot be hashed: {detail}")
            }
            Self::Lifecycle(detail) => write!(formatter, "the lifecycle journal: {detail}"),
        }
    }
}

impl std::error::Error for CoverageError {}

/// One class row from its traces.
///
/// The trigger-reach set is the **class's own** sessions and nothing else. Work
/// 2 says `stale` means the skill's trigger no longer matches the class that
/// used to activate it, so a skill reaching one class says nothing about
/// another class that names it: a union over the whole trace set would let a
/// single session cover every class, which is the defect this function exists
/// to avoid.
fn class_row(
    class: &str,
    group: &[&Trace],
    catalog: &Catalog,
    by_name: &BTreeMap<&str, &Evidence>,
) -> ClassRow {
    let sessions = group.len() as u64;
    let named: BTreeSet<String> = group
        .iter()
        .flat_map(|trace| trace.skills.iter().cloned())
        .collect();
    let installed: Vec<&str> = named
        .iter()
        .map(String::as_str)
        .filter(|name| by_name.contains_key(name))
        .collect();
    let uninstalled: Vec<String> = named
        .iter()
        .filter(|name| !by_name.contains_key(name.as_str()))
        .cloned()
        .collect();
    let empty = |status, reason| ClassRow {
        class: class.to_owned(),
        sessions,
        status,
        reason,
        skills: Vec::new(),
        uninstalled: uninstalled.clone(),
    };
    if sessions < MIN_SESSIONS {
        return empty(Status::Unknown, VerdictReason::TooFewSessions);
    }
    if installed.is_empty() {
        return empty(Status::Missing, VerdictReason::NoSkill);
    }
    let reached: BTreeSet<String> = group
        .iter()
        .flat_map(|trace| reached_skills(catalog, trace.task()))
        .collect();
    let skills: Vec<SkillVerdict> = installed
        .iter()
        .map(|name| {
            by_name.get(name).map_or_else(
                || SkillVerdict {
                    name: (*name).to_owned(),
                    status: Status::Unknown,
                    reason: VerdictReason::NoCleanRoom,
                },
                |row| {
                    let reach = if reached.contains(*name) {
                        TriggerReach::Reached
                    } else {
                        TriggerReach::Drifted
                    };
                    row.verdict(reach)
                },
            )
        })
        .collect();
    let worst = skills
        .iter()
        .min_by_key(|verdict| verdict.status.rank())
        .map_or((Status::Unknown, VerdictReason::NoCleanRoom), |verdict| {
            (verdict.status, verdict.reason)
        });
    ClassRow {
        class: class.to_owned(),
        sessions,
        status: worst.0,
        reason: worst.1,
        skills,
        uninstalled,
    }
}

/// The skills a session's prose reaches by its own description.
fn reached_skills(catalog: &Catalog, prose: &str) -> BTreeSet<String> {
    let task = Task::new(prose);
    let activations = Activations::new(catalog);
    activations
        .matching(&task)
        .iter()
        .map(|hit| hit.name().to_owned())
        .collect()
}

/// The first and last session id of a trace set, as the report names it.
///
/// The smallest and largest id, not the first and last row: a set built by
/// [`Traces::push`] is in insertion order, and a range read from that order
/// would depend on how the caller happened to add its rows.
fn snapshot_range(traces: &Traces) -> String {
    let mut ids = traces.rows().iter().map(Trace::id);
    let Some(first) = ids.next() else {
        return "empty".to_owned();
    };
    let (low, high) = ids.fold((first, first), |(low, high), id| {
        (low.min(id), high.max(id))
    });
    if low == high {
        low.to_owned()
    } else {
        format!("{low} .. {high}")
    }
}

/// The content digest of a material's file map.
fn content_digest(files: &BTreeMap<String, String>) -> String {
    let object = Json::Object(
        files
            .iter()
            .map(|(path, hash)| (path.clone(), Json::text(hash.as_str())))
            .collect(),
    );
    blake3::hash(object.to_text().as_bytes())
        .to_hex()
        .to_string()
}

/// The first line that differs between two reports.
fn first_difference(actual: &str, expected: &str) -> String {
    for (number, (left, right)) in actual.lines().zip(expected.lines()).enumerate() {
        if left != right {
            return format!(
                "line {} reads {left:?} and the inputs render {right:?}",
                number + 1
            );
        }
    }
    format!(
        "the file holds {} lines and the inputs render {}",
        actual.lines().count(),
        expected.lines().count()
    )
}

/// A sorted, duplicate-free copy of a list of strings.
fn sorted<I, S>(items: I) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let set: BTreeSet<String> = items
        .into_iter()
        .map(|item| item.as_ref().to_owned())
        .collect();
    set.into_iter().collect()
}

/// A JSON array of text.
fn text_array(items: &[String]) -> Json {
    Json::Array(items.iter().map(|item| Json::text(item.as_str())).collect())
}

/// The whole words of a lowercased text.
fn words_of(text: &str) -> BTreeSet<String> {
    text.split(|character: char| !character.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// One required string member.
fn required_text(value: &Json, key: &str) -> Result<String, String> {
    match value.get(key).and_then(Json::as_text) {
        Some(text) if !text.trim().is_empty() => Ok(text.to_owned()),
        Some(_) => Err(format!("`{key}` is empty")),
        None => Err(format!("`{key}` is missing or is not a string")),
    }
}

/// One optional array of strings.
fn optional_array(value: &Json, key: &str) -> Result<Vec<String>, String> {
    let Some(field) = value.get(key) else {
        return Ok(Vec::new());
    };
    let Json::Array(items) = field else {
        return Err(format!("`{key}` is not an array"));
    };
    let mut texts = Vec::new();
    for item in items {
        let Some(text) = item.as_text() else {
            return Err(format!("`{key}` holds a value that is not a string"));
        };
        texts.push(text.to_owned());
    }
    Ok(sorted(texts))
}

#[cfg(test)]
#[path = "coverage_tests.rs"]
mod tests;
