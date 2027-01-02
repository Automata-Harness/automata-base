//! The workflow analyst: a defect ledger from four sources.
//!
//! The analyst is the reading half of the improvement loop. It does not propose
//! a change, and it does not call a model to count anything. It reads the four
//! records the session already wrote - the event logs, the board's `findings`,
//! the gate logs and the diffs - and turns what recurs into a [`Ledger`] of
//! [`LedgerEntry`] values.
//!
//! The central rule is in the item that built this module: **a finding names
//! one of the four sources, and a fact with no evidence is not a finding.** A
//! transcript alone would miss the expensive defects (an item whose scope
//! cannot hold its own work, a test named for a guard that never builds the
//! case, a comment the code contradicts), so a source that was not passed in
//! produces no entries rather than invented ones.
//!
//! # Counting is a rule, judgement is a callback
//!
//! Counting a repeated tool call, grouping a gate step's failures and matching
//! a changed path against a scope are deterministic. Deciding that two findings
//! are the same kind of defect is not. [`analyse`] uses rules only; [`analyse_with`]
//! takes a [`Judge`] and consults it **only** when no rule classifies the text.
//! The judge's result is still an entry with the same evidence, so a model can
//! add a class but cannot add an unsourced complaint.
//!
//! # The ledger is data
//!
//! [`DefectClass`] is a closed set, not a prose tag. [`Source`] is a closed set
//! of the four records. [`Ledger::to_json`] renders the versioned document the
//! `replen improve analyse` command writes, and [`Ledger::write`] writes it. The
//! rendering is deterministic: entries are sorted by cost, class and id, and
//! the JSON object is `serde_json`'s ordered map.
//!
//! # What this module does not read
//!
//! The event logs are SQLite databases and the board is Markdown. This module
//! owns the classification and grouping, not the storage format: a caller that
//! has the log and the board (the CLI verb) turns them into [`TraceEvent`],
//! [`BoardFinding`], [`GateLog`] and [`ItemDiff`] values. That boundary keeps
//! the analyst independent of the store while leaving one place, the caller,
//! that can decide a malformed record is unreadable rather than empty.

use std::collections::BTreeMap;
use std::error::Error;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

/// The closed set of defects the analyst can name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DefectClass {
    /// A stated property no test could falsify.
    ClaimWithoutTest,
    /// The item's globs do not cover its own body.
    ScopeCannotHoldWork,
    /// A document or comment the code contradicts.
    DocContradictsCode,
    /// The record says one thing and the tree another.
    BoardTreeDrift,
    /// The same call the brief could have pre-answered.
    RepeatedToolCall,
    /// A command that failed for a reason the brief could prevent.
    ErrorInCommand,
    /// A defect a later audit found in reviewed work.
    ReviewerMissed,
}

impl DefectClass {
    /// Every class, in the order the ledger prints them.
    pub const ALL: [Self; 7] = [
        Self::ClaimWithoutTest,
        Self::ScopeCannotHoldWork,
        Self::DocContradictsCode,
        Self::BoardTreeDrift,
        Self::RepeatedToolCall,
        Self::ErrorInCommand,
        Self::ReviewerMissed,
    ];

    /// The class a wire name spells, or `None` for a name outside the set.
    #[must_use]
    pub fn from_wire(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|class| class.as_wire() == text)
    }

    /// The one-line wire form.
    #[must_use]
    pub const fn as_wire(self) -> &'static str {
        match self {
            Self::ClaimWithoutTest => "claim-without-test",
            Self::ScopeCannotHoldWork => "scope-cannot-hold-work",
            Self::DocContradictsCode => "doc-contradicts-code",
            Self::BoardTreeDrift => "board-tree-drift",
            Self::RepeatedToolCall => "repeated-tool-call",
            Self::ErrorInCommand => "error-in-command",
            Self::ReviewerMissed => "reviewer-missed",
        }
    }

    /// What the class means, in the item's words.
    #[must_use]
    pub const fn description(self) -> &'static str {
        match self {
            Self::ClaimWithoutTest => "a stated property no test could falsify",
            Self::ScopeCannotHoldWork => "the item's globs do not cover its own body",
            Self::DocContradictsCode => "a document or comment the code contradicts",
            Self::BoardTreeDrift => "the record says one thing, the tree another",
            Self::RepeatedToolCall => "the same call the brief could have pre-answered",
            Self::ErrorInCommand => "a command that failed for a reason the brief could prevent",
            Self::ReviewerMissed => "a defect a later audit found in reviewed work",
        }
    }
}

impl fmt::Display for DefectClass {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_wire())
    }
}

/// Which of the four records an entry came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Source {
    /// The session's replayable event log.
    EventLog,
    /// The board's `findings` fields.
    BoardFindings,
    /// A log under `target/gates/`.
    GateLog,
    /// What an item changed against its scope.
    Diff,
}

impl Source {
    /// The source a wire name spells, or `None` for a name outside the set.
    #[must_use]
    pub fn from_wire(text: &str) -> Option<Self> {
        [
            Self::EventLog,
            Self::BoardFindings,
            Self::GateLog,
            Self::Diff,
        ]
        .into_iter()
        .find(|source| source.as_wire() == text)
    }

    /// The one-line wire form.
    #[must_use]
    pub const fn as_wire(self) -> &'static str {
        match self {
            Self::EventLog => "event-log",
            Self::BoardFindings => "board-findings",
            Self::GateLog => "gate-log",
            Self::Diff => "diff",
        }
    }
}

impl fmt::Display for Source {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_wire())
    }
}

/// Where an entry can be checked: a path, a line and an identifier.
///
/// A [`TraceEvent`] names a sequence number rather than a line, so `line` is
/// optional; `id` is never empty, because an entry without an identifier is an
/// entry a reader cannot look up. [`Evidence::new`] returns `None` for a blank
/// path, and the analyst drops that entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Evidence {
    /// The file the evidence is in, relative to the workspace root.
    pub path: String,
    /// The line in that file, when the record has lines.
    pub line: Option<u64>,
    /// The item id, event sequence or finding id that names the fact.
    pub id: String,
}

impl Evidence {
    /// Evidence at `path`, with an optional line and an identifier.
    ///
    /// Returns `None` when the path is blank or only whitespace. An identifier
    /// that is blank falls back to the path: the path is still evidence, and a
    /// path-only entry is better than a made-up id.
    #[must_use]
    pub fn new(path: impl Into<String>, line: Option<u64>, id: impl Into<String>) -> Option<Self> {
        let path = path.into();
        if path.trim().is_empty() {
            return None;
        }
        let mut id = id.into();
        if id.trim().is_empty() {
            id.clone_from(&path);
        }
        Some(Self { path, line, id })
    }
}

/// One defect in the ledger.
///
/// `count` is how many times the source produced the fact, and `cost` is the
/// number the item asks an improver to sort by: turns spent or fix rounds
/// triggered. `first_seen` and `last_seen` are positions in the source's
/// deterministic order, not wall-clock times, so two runs over the same input
/// produce the same entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LedgerEntry {
    /// A stable identifier for this entry.
    pub id: String,
    /// What kind of defect it is.
    pub class: DefectClass,
    /// Which record produced it.
    pub source: Source,
    /// The fact a reader can check.
    pub evidence: Evidence,
    /// How many times the source produced it.
    pub count: u64,
    /// The rework the defect caused, as a number.
    pub cost: u64,
    /// The first position in the source where it appeared.
    pub first_seen: u64,
    /// The last position in the source where it appeared.
    pub last_seen: u64,
}

/// The defect ledger: data, sorted by what caused the most rework.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ledger {
    entries: Vec<LedgerEntry>,
}

/// The ledger document's version.
pub const LEDGER_SCHEMA: &str = "replen.improve/1";

impl Ledger {
    /// A ledger over `entries`, sorted by cost and then by a stable key.
    ///
    /// An entry with a blank evidence path cannot be checked, so it is dropped
    /// here even if a caller constructed it by hand. That is the same rule as
    /// the parser's: no finding without evidence.
    #[must_use]
    pub fn new(mut entries: Vec<LedgerEntry>) -> Self {
        entries.retain(|entry| !entry.evidence.path.trim().is_empty());
        entries.sort_by(|left, right| {
            right
                .cost
                .cmp(&left.cost)
                .then_with(|| left.class.cmp(&right.class))
                .then_with(|| left.id.cmp(&right.id))
        });
        Self { entries }
    }

    /// The entries, most expensive first.
    #[must_use]
    pub fn entries(&self) -> &[LedgerEntry] {
        &self.entries
    }

    /// How many entries the ledger holds.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the ledger is empty.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// How many entries of `class` the ledger holds.
    #[must_use]
    pub fn count_of(&self, class: DefectClass) -> u64 {
        self.entries
            .iter()
            .filter(|entry| entry.class == class)
            .map(|entry| entry.count)
            .sum()
    }

    /// The versioned document a reader or a later improver consumes.
    ///
    /// The shape is `{ "schema": "replen.improve/1", "entries": [...] }`. Every
    /// entry carries the eight fields the item names, and evidence is an object
    /// rather than a rendered sentence so a tool can open the path and line.
    #[must_use]
    pub fn to_json(&self) -> Value {
        let entries: Vec<Value> = self.entries.iter().map(entry_json).collect();
        json!({
            "schema": LEDGER_SCHEMA,
            "entries": entries,
        })
    }

    /// Parse a ledger document and validate its schema and closed sets.
    ///
    /// This is the reader a later improver uses. An unknown schema, an
    /// unknown class or source, a missing evidence path and a missing numeric
    /// field are refused rather than defaulted: a ledger that silently drops
    /// a name is a ledger whose closed set is not closed.
    ///
    /// # Errors
    ///
    /// Returns [`LedgerError`] when the document is not JSON, is not the
    /// versioned shape, or contains a value outside the closed vocabulary.
    pub fn parse(text: &str) -> Result<Self, LedgerError> {
        let value: Value =
            serde_json::from_str(text).map_err(|error| LedgerError::new(error.to_string()))?;
        let schema = value
            .get("schema")
            .and_then(Value::as_str)
            .ok_or_else(|| LedgerError::new("the document has no string schema"))?;
        if schema != LEDGER_SCHEMA {
            return Err(LedgerError::new(format!(
                "schema `{schema}` is not `{LEDGER_SCHEMA}`"
            )));
        }
        let entries = value
            .get("entries")
            .and_then(Value::as_array)
            .ok_or_else(|| LedgerError::new("the document has no entries array"))?;
        let mut parsed = Vec::with_capacity(entries.len());
        for (index, entry) in entries.iter().enumerate() {
            parsed.push(parse_entry(entry, index)?);
        }
        Ok(Self::new(parsed))
    }

    /// The document, pretty-printed with a trailing newline.
    ///
    /// # Errors
    ///
    /// Returns [`io::Error`] when a value cannot be rendered. JSON rendering of
    /// this shape is infallible in practice; the result is returned rather than
    /// unwrapped so a caller never has to assume it.
    pub fn render_json(&self) -> Result<String, io::Error> {
        let mut text = serde_json::to_string_pretty(&self.to_json()).map_err(io::Error::other)?;
        text.push('\n');
        Ok(text)
    }

    /// Write the ledger to `path`, creating its parent directory.
    ///
    /// This is the write half of `replen improve analyse`; a dry run calls
    /// [`Ledger::render_json`] and never this method.
    ///
    /// # Errors
    ///
    /// Returns [`AnalystError::Io`] when the parent cannot be created or the
    /// file cannot be written.
    pub fn write(&self, path: &Path) -> Result<(), AnalystError> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|source| AnalystError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let text = self.render_json().map_err(|source| AnalystError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        fs::write(path, text).map_err(|source| AnalystError::Io {
            path: path.to_path_buf(),
            source,
        })
    }
}

/// A ledger document that cannot be trusted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LedgerError {
    detail: String,
}

impl LedgerError {
    fn new(detail: impl Into<String>) -> Self {
        Self {
            detail: detail.into(),
        }
    }
}

impl fmt::Display for LedgerError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.detail)
    }
}

impl Error for LedgerError {}

/// One entry from a parsed ledger document.
fn parse_entry(value: &Value, index: usize) -> Result<LedgerEntry, LedgerError> {
    let field = |name: &str| {
        value
            .get(name)
            .ok_or_else(|| LedgerError::new(format!("entry {index} has no `{name}`")))
    };
    let id = field("id")?
        .as_str()
        .filter(|id| !id.trim().is_empty())
        .ok_or_else(|| LedgerError::new(format!("entry {index} has no string id")))?
        .to_owned();
    let class = DefectClass::from_wire(
        field("class")?
            .as_str()
            .ok_or_else(|| LedgerError::new(format!("entry {index} has no string class")))?,
    )
    .ok_or_else(|| LedgerError::new(format!("entry {index} has an unknown class")))?;
    let source = Source::from_wire(
        field("source")?
            .as_str()
            .ok_or_else(|| LedgerError::new(format!("entry {index} has no string source")))?,
    )
    .ok_or_else(|| LedgerError::new(format!("entry {index} has an unknown source")))?;
    let evidence = field("evidence")?;
    let path = evidence
        .get("path")
        .and_then(Value::as_str)
        .ok_or_else(|| LedgerError::new(format!("entry {index} has no evidence path")))?;
    let line = evidence.get("line").and_then(Value::as_u64);
    let evidence_id = evidence.get("id").and_then(Value::as_str).unwrap_or("");
    let evidence = Evidence::new(path, line, evidence_id)
        .ok_or_else(|| LedgerError::new(format!("entry {index} has blank evidence")))?;
    let number = |name: &str| {
        value
            .get(name)
            .and_then(Value::as_u64)
            .ok_or_else(|| LedgerError::new(format!("entry {index} has no numeric `{name}`")))
    };
    Ok(LedgerEntry {
        id,
        class,
        source,
        evidence,
        count: number("count")?,
        cost: number("cost")?,
        first_seen: number("first_seen")?,
        last_seen: number("last_seen")?,
    })
}

/// One `findings` entry from an item's front matter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoardFinding {
    /// The item id, such as `A6.16`.
    pub item: String,
    /// The item file, relative to the workspace root.
    pub path: String,
    /// The line the finding starts on.
    pub line: u64,
    /// The finding text.
    pub text: String,
}

/// One item's declared scope and the paths its commit changed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ItemDiff {
    /// The item id.
    pub item: String,
    /// The globs in the item's `scope` field.
    pub scope: Vec<String>,
    /// The paths the item changed.
    pub changed: Vec<String>,
    /// The commit the diff is against, when the caller knows it.
    pub commit: Option<String>,
}

/// One fact read from a session's event log.
///
/// The store owns the SQLite file; the caller maps a `tool_call.started` or
/// `tool_call.finished` row into this shape. `seq` is the event's position, and
/// `at` is its timestamp in milliseconds, so grouping and first/last seen are
/// deterministic without reading a clock now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TraceEvent {
    /// The session the event belongs to.
    pub session: String,
    /// The event's position in the log.
    pub seq: u64,
    /// The event's timestamp, in milliseconds.
    pub at: u64,
    /// The tool name.
    pub tool: String,
    /// The arguments, as the log recorded them.
    pub arguments: String,
    /// Whether the call succeeded.
    pub ok: bool,
    /// The typed error code when it did not.
    pub code: Option<String>,
    /// The log path, relative to the workspace root.
    pub path: String,
}

/// One gate log under `target/gates/`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GateLog {
    /// The log's path, relative to the workspace root.
    pub path: String,
    /// The step the log belongs to, when the caller knows it.
    pub step: String,
    /// The step's exit code.
    pub exit: i32,
    /// The log text.
    pub text: String,
}

/// The four sources, already read into the shapes the analyst classifies.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sources {
    /// The board's findings, current and historical.
    pub board: Vec<BoardFinding>,
    /// What each item changed against its scope.
    pub diffs: Vec<ItemDiff>,
    /// The event facts about tool calls.
    pub events: Vec<TraceEvent>,
    /// The gate logs.
    pub gates: Vec<GateLog>,
}

/// A classification a rule cannot make.
///
/// The analyst calls this only after every rule has declined the text. A model
/// is the usual implementation; a test uses a closure that counts its calls.
pub trait Judge {
    /// Classify `text`, or return `None` to leave it out of the ledger.
    fn classify(&self, text: &str) -> Option<DefectClass>;
}

/// What the analyst could not read.
#[derive(Debug)]
pub enum AnalystError {
    /// A path could not be read.
    Io {
        /// The path that failed.
        path: PathBuf,
        /// The underlying error.
        source: io::Error,
    },
    /// A Markdown record was not shaped like a board item.
    Malformed {
        /// The file.
        path: PathBuf,
        /// The line, when the parser has one.
        line: Option<u64>,
        /// What was wrong.
        detail: String,
    },
}

impl fmt::Display for AnalystError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => {
                write!(formatter, "cannot read {}: {source}", path.display())
            }
            Self::Malformed { path, line, detail } => match line {
                Some(line) => write!(formatter, "{}:{line}: {detail}", path.display()),
                None => write!(formatter, "{}: {detail}", path.display()),
            },
        }
    }
}

impl Error for AnalystError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Malformed { .. } => None,
        }
    }
}

/// One item as the board reader sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoardItem {
    /// The item id.
    pub id: String,
    /// The item file, relative to the workspace root.
    pub path: String,
    /// The item's state, verbatim from the front matter.
    pub state: String,
    /// The frozen commit the item's lane produced, when the board names one.
    pub commit: Option<String>,
    /// The item's `scope` globs.
    pub scope: Vec<String>,
    /// The item's findings, in file order.
    pub findings: Vec<BoardFinding>,
}

impl BoardItem {
    /// Parse one item from its Markdown text, without a directory.
    ///
    /// The historical reader uses this to classify a version of an item that
    /// a commit holds but the working tree no longer does.
    ///
    /// # Errors
    ///
    /// Returns [`AnalystError::Malformed`] when the front matter starts and
    /// does not close.
    pub fn parse(relative: &str, text: &str) -> Result<Option<Self>, AnalystError> {
        parse_item(relative, text)
    }
}

/// The board, read from a directory of Markdown items.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Board {
    items: Vec<BoardItem>,
}

impl Board {
    /// Read every item in `directory`, skipping `INDEX.md` and `SPEC.md`.
    ///
    /// Paths in the returned records are relative to `workspace`. The parser is
    /// deliberately narrow: it reads the front matter fields the analyst needs
    /// (`id`, `scope`, `findings`) and leaves the body to the item author. A
    /// malformed front matter is an error, not an empty board.
    ///
    /// # Errors
    ///
    /// Returns [`AnalystError::Io`] when the directory or a file cannot be read,
    /// and [`AnalystError::Malformed`] when `findings` is not a list or scalar.
    pub fn read(workspace: &Path, directory: &Path) -> Result<Self, AnalystError> {
        let entries = fs::read_dir(directory).map_err(|source| AnalystError::Io {
            path: directory.to_path_buf(),
            source,
        })?;
        let mut paths = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|source| AnalystError::Io {
                path: directory.to_path_buf(),
                source,
            })?;
            let path = entry.path();
            if path.extension().is_some_and(|ext| ext == "md")
                && path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_none_or(|name| name != "INDEX.md" && name != "SPEC.md")
            {
                paths.push(path);
            }
        }
        paths.sort();
        let mut items = Vec::new();
        for path in paths {
            let text = fs::read_to_string(&path).map_err(|source| AnalystError::Io {
                path: path.clone(),
                source,
            })?;
            let relative = relative_path(workspace, &path);
            let item = parse_item(&relative, &text)?;
            if let Some(item) = item {
                items.push(item);
            }
        }
        items.sort_by(|left, right| left.id.cmp(&right.id));
        Ok(Self { items })
    }

    /// The items, in id order.
    #[must_use]
    pub fn items(&self) -> &[BoardItem] {
        &self.items
    }

    /// Every finding on the board, in item and file order.
    #[must_use]
    pub fn findings(&self) -> Vec<BoardFinding> {
        self.items
            .iter()
            .flat_map(|item| item.findings.iter().cloned())
            .collect()
    }

    /// One item's scope globs, when the item is on the board.
    #[must_use]
    pub fn scope_of(&self, id: &str) -> Option<&[String]> {
        self.items
            .iter()
            .find(|item| item.id == id)
            .map(|item| item.scope.as_slice())
    }
}

/// Classify `sources` with rules only.
///
/// `scope` resolves the board's scope language. The one implementation is
/// `crate::replen_plan::matches`; this module does not carry a second glob grammar.
#[must_use]
pub fn analyse(sources: &Sources, scope: &dyn Scope) -> Ledger {
    analyse_with(sources, &NoJudge, scope)
}

/// Classify `sources`, asking `judge` only when no rule classifies a finding.
///
/// Counting, grouping and the scope comparison stay deterministic. The judge's
/// answer is treated as one more classification, and the entry keeps the
/// board's evidence; a judge that returns `None` produces no entry rather than a
/// guess.
#[must_use]
pub fn analyse_with(sources: &Sources, judge: &dyn Judge, scope: &dyn Scope) -> Ledger {
    let mut entries = Vec::new();
    entries.extend(board_entries(sources, judge));
    entries.extend(diff_entries(sources, scope));
    entries.extend(event_entries(sources));
    entries.extend(gate_entries(sources));
    Ledger::new(entries)
}

/// Resolve which changed paths an item's scope does not cover.
///
/// The trait exists so the analyst does not grow a second path matcher. The
/// caller implements it with `crate::replen_plan::matches`, the workspace's one
/// full-grammar scope matcher; a test may implement a small fixture language,
/// and a second production grammar is exactly what the census refuses.
pub trait Scope {
    /// The paths in `changed` that no glob in `scope` covers.
    fn outside(&self, scope: &[String], changed: &[String]) -> Vec<String>;
}

/// The private rule-only judge.
struct NoJudge;

impl Judge for NoJudge {
    fn classify(&self, _text: &str) -> Option<DefectClass> {
        None
    }
}

/// One entry's builder, so a repeated finding keeps its first evidence and
/// grows its count instead of producing the same entry twice.
#[derive(Debug)]
struct Builder {
    class: DefectClass,
    source: Source,
    evidence: Evidence,
    count: u64,
    cost: u64,
    first_seen: u64,
    last_seen: u64,
}

impl Builder {
    const fn new(class: DefectClass, source: Source, evidence: Evidence, position: u64) -> Self {
        Self {
            class,
            source,
            evidence,
            count: 0,
            cost: 0,
            first_seen: position,
            last_seen: position,
        }
    }

    const fn add(&mut self, cost: u64, position: u64) {
        self.count = self.count.saturating_add(1);
        self.cost = self.cost.saturating_add(cost);
        self.last_seen = position;
    }

    fn finish(self, key: &str) -> LedgerEntry {
        LedgerEntry {
            id: format!("{}-{}", self.class.as_wire(), key),
            class: self.class,
            source: self.source,
            evidence: self.evidence,
            count: self.count,
            cost: self.cost,
            first_seen: self.first_seen,
            last_seen: self.last_seen,
        }
    }
}

fn board_entries(sources: &Sources, judge: &dyn Judge) -> Vec<LedgerEntry> {
    let mut builders: BTreeMap<(DefectClass, String), Builder> = BTreeMap::new();
    for (position, finding) in sources.board.iter().enumerate() {
        let Some(class) = classify_by_rule(&finding.text).or_else(|| judge.classify(&finding.text))
        else {
            continue;
        };
        let Some(evidence) = Evidence::new(
            finding.path.clone(),
            Some(finding.line),
            finding.item.clone(),
        ) else {
            continue;
        };
        // Two findings of one class in one item are two entries with their
        // own evidence. The line and the text tell them apart; the item alone
        // collapsed every finding of a class into one. Keeping both means a
        // later version of an item that moved a different finding onto the
        // same line still keeps its own entry.
        let location = if finding.item.trim().is_empty() {
            finding.path.as_str()
        } else {
            finding.item.as_str()
        };
        let key = format!("{location}:{}:{}", finding.line, finding.text);
        let position = u64::try_from(position).unwrap_or(u64::MAX);
        builders
            .entry((class, key))
            .or_insert_with(|| Builder::new(class, Source::BoardFindings, evidence, position))
            .add(1, position);
    }
    builders
        .into_iter()
        .map(|((_, key), builder)| builder.finish(&key))
        .collect()
}

fn diff_entries(sources: &Sources, scope: &dyn Scope) -> Vec<LedgerEntry> {
    let mut entries = Vec::new();
    for (position, diff) in sources.diffs.iter().enumerate() {
        let mut outside: Vec<String> = scope
            .outside(&diff.scope, &diff.changed)
            .into_iter()
            .filter(|path| !path.trim().is_empty())
            .collect();
        outside.sort();
        let Some(first) = outside.first() else {
            continue;
        };
        let Some(evidence) = Evidence::new(first.clone(), None, diff.item.clone()) else {
            continue;
        };
        let count = u64::try_from(outside.len()).unwrap_or(u64::MAX);
        let position = u64::try_from(position).unwrap_or(u64::MAX);
        entries.push(LedgerEntry {
            id: format!(
                "{}-{}",
                DefectClass::ScopeCannotHoldWork.as_wire(),
                if diff.item.trim().is_empty() {
                    first
                } else {
                    &diff.item
                }
            ),
            class: DefectClass::ScopeCannotHoldWork,
            source: Source::Diff,
            evidence,
            count,
            cost: count,
            first_seen: position,
            last_seen: position,
        });
    }
    entries
}

fn note_failure<'a>(
    failed: &mut BTreeMap<(String, String, String), Vec<&'a TraceEvent>>,
    event: &'a TraceEvent,
) {
    failed
        .entry((
            event.session.clone(),
            event.tool.clone(),
            event
                .code
                .clone()
                .unwrap_or_else(|| String::from("unknown")),
        ))
        .or_default()
        .push(event);
}

fn event_entries(sources: &Sources) -> Vec<LedgerEntry> {
    let mut entries = Vec::new();
    let mut repeated: BTreeMap<(String, String, String), Vec<&TraceEvent>> = BTreeMap::new();
    let mut failed: BTreeMap<(String, String, String), Vec<&TraceEvent>> = BTreeMap::new();
    for event in &sources.events {
        if event.path.trim().is_empty() {
            continue;
        }
        if event.tool == "error" {
            note_failure(&mut failed, event);
            continue;
        }
        repeated
            .entry((
                event.session.clone(),
                event.tool.clone(),
                event.arguments.clone(),
            ))
            .or_default()
            .push(event);
        if !event.ok {
            note_failure(&mut failed, event);
        }
    }

    for ((session, tool, arguments), group) in repeated {
        if group.len() < 2 {
            continue;
        }
        let Some(first) = group.first() else {
            continue;
        };
        let Some(evidence) = Evidence::new(
            first.path.clone(),
            None,
            format!("{session}:{}:{}", first.seq, tool),
        ) else {
            continue;
        };
        let extra = u64::try_from(group.len().saturating_sub(1)).unwrap_or(u64::MAX);
        entries.push(LedgerEntry {
            id: format!(
                "{}-{}-{}",
                DefectClass::RepeatedToolCall.as_wire(),
                session,
                stable_key(&tool, &arguments)
            ),
            class: DefectClass::RepeatedToolCall,
            source: Source::EventLog,
            evidence,
            count: extra,
            cost: extra,
            first_seen: first.at,
            last_seen: group.last().map_or(first.at, |event| event.at),
        });
    }

    for ((session, tool, code), group) in failed {
        let Some(first) = group.first() else {
            continue;
        };
        let Some(evidence) = Evidence::new(
            first.path.clone(),
            None,
            format!("{session}:{}:{}", first.seq, tool),
        ) else {
            continue;
        };
        let count = u64::try_from(group.len()).unwrap_or(u64::MAX);
        entries.push(LedgerEntry {
            id: format!(
                "{}-{}-{}",
                DefectClass::ErrorInCommand.as_wire(),
                session,
                stable_key(&tool, &code)
            ),
            class: DefectClass::ErrorInCommand,
            source: Source::EventLog,
            evidence,
            count,
            cost: count,
            first_seen: first.at,
            last_seen: group.last().map_or(first.at, |event| event.at),
        });
    }
    entries
}

fn gate_entries(sources: &Sources) -> Vec<LedgerEntry> {
    let mut builders: BTreeMap<(DefectClass, String, i32), Builder> = BTreeMap::new();
    for (position, gate) in sources.gates.iter().enumerate() {
        if gate.exit == 0 || gate.path.trim().is_empty() {
            continue;
        }
        let lower = gate.text.to_ascii_lowercase();
        let class = if lower.contains("drift") {
            DefectClass::BoardTreeDrift
        } else {
            DefectClass::ErrorInCommand
        };
        let line = gate
            .text
            .lines()
            .position(|line| {
                let lower = line.to_ascii_lowercase();
                lower.contains("error") || lower.contains("fail") || lower.contains("drift")
            })
            .map_or(1, |index| u64::try_from(index).unwrap_or(0) + 1);
        let Some(evidence) = Evidence::new(
            gate.path.clone(),
            Some(line),
            format!("{}:{}:{}", gate.step, gate.exit, line),
        ) else {
            continue;
        };
        let position = u64::try_from(position).unwrap_or(u64::MAX);
        builders
            .entry((class, gate.step.clone(), gate.exit))
            .or_insert_with(|| Builder::new(class, Source::GateLog, evidence, position))
            .add(1, position);
    }
    builders
        .into_iter()
        .map(|((_, step, exit), builder)| builder.finish(&format!("{step}:{exit}")))
        .collect()
}

/// The rule order is the priority: a scope defect is named before a doc
/// contradiction, and a doc contradiction before a claim about a test.
fn classify_by_rule(text: &str) -> Option<DefectClass> {
    let lower = text.to_ascii_lowercase();
    if contains_any(
        &lower,
        &[
            "outside the item's scope",
            "outside its scope",
            "outside the scope",
            "outside the widened scope",
            "outside the narrowed scope",
            "not in scope",
            "scope does not cover",
            "scope cannot hold",
            "scope field",
            "scope named",
            "no cli path",
        ],
    ) {
        return Some(DefectClass::ScopeCannotHoldWork);
    }
    if contains_any(
        &lower,
        &[
            "contradict",
            "doc says",
            "docs say",
            "documentation says",
            "comment says",
            "doc block",
            "says the",
            "says that",
            "states the opposite",
            "overstate",
            "overstates",
        ],
    ) {
        return Some(DefectClass::DocContradictsCode);
    }
    if contains_any(
        &lower,
        &[
            "untested",
            "no end-to-end test",
            "no test",
            "not tested",
            "test named",
            "unpinned",
            "not pinned",
            "only asserts",
            "asserts nothing",
            "red proof",
        ],
    ) || (lower.contains("leaves ") && lower.contains(" green"))
    {
        return Some(DefectClass::ClaimWithoutTest);
    }
    if contains_any(
        &lower,
        &[
            "board drift",
            "board drifted",
            "doctor drift",
            "record says",
            "tree says",
            "lane ... board",
        ],
    ) {
        return Some(DefectClass::BoardTreeDrift);
    }
    if contains_any(
        &lower,
        &[
            "reviewer missed",
            "later audit",
            "reviewed work",
            "audit found",
        ],
    ) {
        return Some(DefectClass::ReviewerMissed);
    }
    if contains_any(
        &lower,
        &[
            "exit code",
            "exits ",
            "failed with",
            "command failed",
            "gate is red",
            "gate failed",
        ],
    ) {
        return Some(DefectClass::ErrorInCommand);
    }
    None
}

fn contains_any(text: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| text.contains(needle))
}

fn entry_json(entry: &LedgerEntry) -> Value {
    let mut object = Map::new();
    object.insert(String::from("id"), Value::String(entry.id.clone()));
    object.insert(
        String::from("class"),
        Value::String(entry.class.as_wire().to_owned()),
    );
    object.insert(
        String::from("source"),
        Value::String(entry.source.as_wire().to_owned()),
    );
    object.insert(String::from("evidence"), evidence_json(&entry.evidence));
    object.insert(String::from("count"), json!(entry.count));
    object.insert(String::from("cost"), json!(entry.cost));
    object.insert(String::from("first_seen"), json!(entry.first_seen));
    object.insert(String::from("last_seen"), json!(entry.last_seen));
    Value::Object(object)
}

fn evidence_json(evidence: &Evidence) -> Value {
    let mut object = Map::new();
    object.insert(String::from("path"), Value::String(evidence.path.clone()));
    match evidence.line {
        Some(line) => {
            object.insert(String::from("line"), json!(line));
        }
        None => {
            object.insert(String::from("line"), Value::Null);
        }
    }
    object.insert(String::from("id"), Value::String(evidence.id.clone()));
    Value::Object(object)
}

/// Read the front matter fields the analyst needs.
///
/// The body is not parsed. A file without front matter is not an item and is
/// skipped; a front matter that starts but does not close is malformed.
fn parse_item(relative: &str, text: &str) -> Result<Option<BoardItem>, AnalystError> {
    let mut lines = text.lines().enumerate();
    let Some((_, first)) = lines.next() else {
        return Ok(None);
    };
    if first.trim_end() != "---" {
        return Ok(None);
    }
    let mut id = String::new();
    let mut state = String::new();
    let mut commit = None;
    let mut scope = Vec::new();
    let mut findings = Vec::new();
    let mut closed = false;
    let mut in_findings = false;
    let mut pending: Option<(String, u64)> = None;

    for (index, line) in lines {
        let number = u64::try_from(index).unwrap_or(u64::MAX) + 1;
        if line.trim_end() == "---" {
            finish_finding(&mut findings, &id, relative, pending.take());
            closed = true;
            break;
        }
        if in_findings {
            if line.trim().is_empty() {
                continue;
            }
            if let Some(rest) = line.trim_start().strip_prefix("- ") {
                finish_finding(&mut findings, &id, relative, pending.take());
                pending = Some((unquote(rest), number));
                continue;
            }
            if line.starts_with(' ') {
                if let Some((text, at)) = pending.take() {
                    let mut text = text;
                    if !text.is_empty() {
                        text.push(' ');
                    }
                    text.push_str(line.trim());
                    pending = Some((text, at));
                } else {
                    pending = Some((unquote(line.trim()), number));
                }
                continue;
            }
            finish_finding(&mut findings, &id, relative, pending.take());
            in_findings = false;
        }
        let Some((key, value)) = split_key(line.trim_end()) else {
            continue;
        };
        match key {
            "id" => id = unquote(value),
            "state" => state = unquote(value),
            "commit" => commit = Some(unquote(value)),
            "scope" => scope = parse_scope(value),
            "findings" => match listed_findings(value, &id, relative, number) {
                Some(values) => findings.extend(values),
                None => in_findings = true,
            },
            _ => {}
        }
    }
    if !closed {
        return Err(AnalystError::Malformed {
            path: PathBuf::from(relative),
            line: None,
            detail: String::from("front matter has no closing `---`"),
        });
    }
    finish_finding(&mut findings, &id, relative, pending.take());
    if id.trim().is_empty() {
        return Ok(None);
    }
    for finding in &mut findings {
        finding.item.clone_from(&id);
    }
    Ok(Some(BoardItem {
        id,
        path: relative.to_owned(),
        state,
        commit,
        scope,
        findings,
    }))
}

/// The findings a one-line `findings:` value names, or `None` for a block.
fn listed_findings(value: &str, item: &str, path: &str, line: u64) -> Option<Vec<BoardFinding>> {
    let value = value.trim();
    if value.is_empty() || value == "[]" || value == "REMOVE" {
        return None;
    }
    if let Ok(list) = serde_json::from_str::<Vec<String>>(value) {
        return Some(
            list.into_iter()
                .enumerate()
                .map(|(offset, text)| BoardFinding {
                    item: item.to_owned(),
                    path: path.to_owned(),
                    line: line + u64::try_from(offset).unwrap_or(0),
                    text,
                })
                .collect(),
        );
    }
    Some(vec![BoardFinding {
        item: item.to_owned(),
        path: path.to_owned(),
        line,
        text: unquote(value),
    }])
}

fn finish_finding(
    findings: &mut Vec<BoardFinding>,
    item: &str,
    path: &str,
    pending: Option<(String, u64)>,
) {
    if let Some((text, line)) = pending
        && !text.trim().is_empty()
    {
        findings.push(BoardFinding {
            item: item.to_owned(),
            path: path.to_owned(),
            line,
            text: unquote(&text),
        });
    }
}

fn split_key(line: &str) -> Option<(&str, &str)> {
    let (key, value) = line.split_once(':')?;
    if key.is_empty() || key.starts_with(' ') {
        return None;
    }
    Some((key, value))
}

fn unquote(value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.len() >= 2
        && trimmed.starts_with('"')
        && trimmed.ends_with('"')
        && let Ok(text) = serde_json::from_str::<String>(trimmed)
    {
        return text;
    }
    if trimmed.len() >= 2 && trimmed.starts_with('\'') && trimmed.ends_with('\'') {
        return trimmed[1..trimmed.len() - 1].to_owned();
    }
    trimmed.to_owned()
}

fn parse_scope(value: &str) -> Vec<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed == "[]" {
        return Vec::new();
    }
    if let Ok(list) = serde_json::from_str::<Vec<String>>(trimmed) {
        return list;
    }
    trimmed
        .trim_start_matches('[')
        .trim_end_matches(']')
        .split(',')
        .map(unquote)
        .filter(|scope| !scope.is_empty())
        .collect()
}

fn relative_path(workspace: &Path, path: &Path) -> String {
    path.strip_prefix(workspace)
        .unwrap_or(path)
        .to_string_lossy()
        .into_owned()
}

/// A short, path-safe key for a JSON id. It keeps ASCII alphanumerics and
/// replaces every other byte with `-`, so an argument that contains a newline
/// or a slash cannot make a second path.
fn stable_key(left: &str, right: &str) -> String {
    let mut key = String::with_capacity(left.len() + right.len() + 1);
    for byte in left
        .bytes()
        .chain(std::iter::once(b'-'))
        .chain(right.bytes())
    {
        if byte.is_ascii_alphanumeric() {
            key.push(char::from(byte));
        } else {
            key.push('-');
        }
    }
    key
}
