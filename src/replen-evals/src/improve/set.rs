//! The two task splits: `train/` the improver sees, `frozen/` it never does.
//!
//! The central requirement of the improvement loop is that a candidate is
//! scored on tasks it was not tuned on. That requirement is only real if the
//! frozen set is (a) committed, (b) locked, and (c) outside the improver's
//! tools. This module owns (a) and (b): the corpus is a committed JSON document,
//! and [`Frozen::load`] refuses a corpus whose canonical content no longer
//! matches `frozen/lock.json`.
//!
//! The sets are deliberately self-contained: a task carries its seed files and
//! its acceptance check inline, so the frozen set is the corpus file and the
//! lock, nothing else. The checks are data rather than code so the set can be
//! read, diffed and re-sealed without a build; [`Check`] is a closed enum with
//! two deterministic kinds and nothing that asks a model.
//!
//! # Why the set is not `fixtures/bench`
//!
//! `H8.9` owns the benchmark runner and its corpus measures the harness's cost.
//! This set measures an *instruction change*: the same runner can execute it,
//! but the set, its split and its freeze rule belong to the loop, not to the
//! benchmark crate. Coupling them would mean a benchmark change re-seals the
//! evaluation set, which is exactly the measurement editing itself.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Component, Path};

use crate::replen_core::WORKSPACE_MARKER;
use serde_json::Value;

use crate::replen_evals::improve::{ImproveError, Refusal, seal};

/// The schema a task-set document declares.
pub const SET_SCHEMA: &str = "replen.improve-set/1";

/// The schema the frozen lock declares.
pub const LOCK_SCHEMA: &str = "replen.improve-frozen/1";

/// The committed training corpus, relative to the workspace root.
///
/// A function rather than a constant because a `const` cannot concatenate
/// [`WORKSPACE_MARKER`] with the rest of the path.
#[must_use]
pub fn train_file() -> String {
    format!("{WORKSPACE_MARKER}/improve/train/corpus.json")
}

/// The committed frozen corpus, relative to the workspace root.
#[must_use]
pub fn frozen_file() -> String {
    format!("{WORKSPACE_MARKER}/improve/frozen/corpus.json")
}

/// The committed frozen lock, relative to the workspace root.
#[must_use]
pub fn lock_file() -> String {
    format!("{WORKSPACE_MARKER}/improve/frozen/lock.json")
}

/// The smallest frozen set that can separate an improvement from noise.
///
/// Eight tasks is a choice, recorded in the README: it is small enough to run in
/// a wave and large enough that one task's random pass or fail cannot decide the
/// verdict by itself. A smaller set is refused by the frozen loader.
pub const MIN_TASKS: usize = 8;

/// Which split a corpus belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Visibility {
    /// The training split, visible to the improver.
    Train,
    /// The frozen evaluation set, never visible to the improver.
    Frozen,
}

impl Visibility {
    /// The name the corpus document uses.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Train => "train",
            Self::Frozen => "frozen",
        }
    }

    /// The visibility a wire name spells, if any.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "train" => Some(Self::Train),
            "frozen" => Some(Self::Frozen),
            _ => None,
        }
    }
}

/// A deterministic acceptance check.
///
/// Two kinds, both a statement about the workspace after the run: a file has
/// exactly these bytes, or a file is absent. Neither calls a model, a clock or
/// a toolchain, so the same workspace produces the same verdict on any host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Check {
    path: String,
    contents: Option<String>,
}

impl Check {
    /// A check that `path` holds exactly `contents`.
    ///
    /// # Errors
    ///
    /// [`Refusal::BadPath`] when the path is not a plain relative path.
    pub fn file_equals(path: &str, contents: &str) -> Result<Self, Refusal> {
        Ok(Self {
            path: check_path(path)?,
            contents: Some(contents.to_owned()),
        })
    }

    /// A check that `path` is absent.
    ///
    /// # Errors
    ///
    /// [`Refusal::BadPath`] when the path is not a plain relative path.
    pub fn file_absent(path: &str) -> Result<Self, Refusal> {
        Ok(Self {
            path: check_path(path)?,
            contents: None,
        })
    }

    /// The path the check reads.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// The bytes the check requires, or `None` when it requires absence.
    #[must_use]
    pub fn contents(&self) -> Option<&str> {
        self.contents.as_deref()
    }

    /// Run the check over `workspace`.
    ///
    /// # Errors
    ///
    /// [`ImproveError::Io`] when a file exists but cannot be read; a missing
    /// file is a verdict, not an error.
    pub fn run(&self, workspace: &Path) -> Result<TaskVerdict, ImproveError> {
        let target = workspace.join(&self.path);
        match fs::read_to_string(&target) {
            Ok(found) => self.contents.as_ref().map_or_else(
                || {
                    Ok(TaskVerdict {
                        accepted: false,
                        detail: format!("{} is present", self.path),
                    })
                },
                |expected| {
                    let accepted = &found == expected;
                    let detail = if accepted {
                        format!("{} has the expected bytes", self.path)
                    } else {
                        format!(
                            "{} has {} bytes, not the expected {}",
                            self.path,
                            found.len(),
                            expected.len()
                        )
                    };
                    Ok(TaskVerdict { accepted, detail })
                },
            ),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if self.contents.is_none() {
                    Ok(TaskVerdict {
                        accepted: true,
                        detail: format!("{} is absent", self.path),
                    })
                } else {
                    Ok(TaskVerdict {
                        accepted: false,
                        detail: format!("{} is absent", self.path),
                    })
                }
            }
            Err(source) => Err(ImproveError::Io {
                path: target,
                source,
            }),
        }
    }
}

/// The verdict one deterministic check produced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskVerdict {
    accepted: bool,
    detail: String,
}

impl TaskVerdict {
    /// Whether the check accepted the workspace.
    #[must_use]
    pub const fn accepted(&self) -> bool {
        self.accepted
    }

    /// What the check measured, in words.
    #[must_use]
    pub fn detail(&self) -> &str {
        &self.detail
    }
}

/// One task in a split.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Task {
    id: String,
    title: String,
    statement: String,
    files: Vec<(String, String)>,
    check: Check,
}

impl Task {
    /// The task's identifier.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The task's human title.
    #[must_use]
    pub fn title(&self) -> &str {
        &self.title
    }

    /// The statement the agent is given.
    #[must_use]
    pub fn statement(&self) -> &str {
        &self.statement
    }

    /// The seed files, in path order.
    #[must_use]
    pub fn files(&self) -> &[(String, String)] {
        &self.files
    }

    /// The acceptance check.
    #[must_use]
    pub const fn check(&self) -> &Check {
        &self.check
    }

    /// Write the seed files into `workspace`, creating parents.
    ///
    /// # Errors
    ///
    /// [`ImproveError::Io`] when a directory or file cannot be written.
    pub fn seed(&self, workspace: &Path) -> Result<(), ImproveError> {
        for (path, contents) in &self.files {
            let target = workspace.join(path);
            if let Some(parent) = target.parent()
                && !parent.as_os_str().is_empty()
            {
                fs::create_dir_all(parent).map_err(|source| ImproveError::Io {
                    path: parent.to_path_buf(),
                    source,
                })?;
            }
            fs::write(&target, contents).map_err(|source| ImproveError::Io {
                path: target,
                source,
            })?;
        }
        Ok(())
    }

    /// Run the acceptance check over `workspace`.
    ///
    /// # Errors
    ///
    /// [`ImproveError::Io`] when a file exists but cannot be read.
    pub fn run(&self, workspace: &Path) -> Result<TaskVerdict, ImproveError> {
        self.check.run(workspace)
    }

    /// The digest of the task's content, without its id.
    ///
    /// This is what "the frozen set is not what it was tuned on" compares: two
    /// sets can reuse a title or an id shape and still be the same task, and the
    /// only honest test is whether the statement, the seeds and the check are
    /// the same content under another name.
    #[must_use]
    pub fn content_digest(&self) -> String {
        let mut parts = vec![self.title.clone(), self.statement.clone()];
        for (path, contents) in &self.files {
            parts.push("file".to_owned());
            parts.push(path.clone());
            parts.push(contents.clone());
        }
        parts.push("check".to_owned());
        parts.push(self.check.path().to_owned());
        parts.push(self.check.contents().unwrap_or("<absent>").to_owned());
        seal(parts.iter().map(String::as_str))
    }

    /// The digest of the task including its id.
    #[must_use]
    pub fn digest(&self) -> String {
        seal([self.id.as_str(), self.content_digest().as_str()])
    }
}

/// A loaded split, in id order.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Set {
    visibility: Visibility,
    tasks: Vec<Task>,
}

impl Set {
    const fn len(&self) -> usize {
        self.tasks.len()
    }

    fn digest(&self) -> String {
        let mut parts = vec![self.visibility.as_str().to_owned()];
        for task in &self.tasks {
            parts.push(task.digest());
        }
        seal(parts.iter().map(String::as_str))
    }

    fn canonical(&self) -> String {
        let mut parts = vec![self.visibility.as_str().to_owned()];
        for task in &self.tasks {
            parts.push(task.id.clone());
            parts.push(task.content_digest());
        }
        seal(parts.iter().map(String::as_str))
    }
}

/// The frozen evaluation set, loaded and verified against its lock.
///
/// The constructor is not public: [`crate::replen_evals::improve::Tester::new`] is the door,
/// and it belongs to the tester. The improver type has no method returning this
/// value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frozen(Set);

impl Frozen {
    /// Load and verify the frozen set under `root`.
    ///
    /// The lock names the digest and the task count; a corpus whose content no
    /// longer matches is refused rather than measured, because a moved frozen
    /// set is a changed ruler and the round it belonged to is no longer
    /// comparable.
    ///
    /// # Errors
    ///
    /// [`ImproveError::Set`] when the corpus, the lock or their agreement is
    /// wrong, and [`ImproveError::Io`] when a file cannot be read.
    pub(crate) fn load(root: &Path) -> Result<Self, ImproveError> {
        let path = root.join(frozen_file());
        let set = parse_set(&path, Visibility::Frozen)?;
        if set.len() < MIN_TASKS {
            return Err(ImproveError::Set {
                path,
                reason: format!(
                    "holds {} task(s); the frozen set needs at least {MIN_TASKS}",
                    set.len()
                ),
            });
        }
        let lock_path = root.join(lock_file());
        let lock = read_json(&lock_path)?;
        only_keys(&lock, &["schema", "digest", "tasks", "reason"], &lock_path)?;
        let schema = string_field(&lock, "schema", &lock_path)?;
        if schema != LOCK_SCHEMA {
            return Err(ImproveError::Set {
                path: lock_path,
                reason: format!("schema is `{schema}`, not `{LOCK_SCHEMA}`"),
            });
        }
        let digest = string_field(&lock, "digest", &lock_path)?;
        if digest != set.digest() {
            return Err(ImproveError::Set {
                path: lock_path,
                reason: format!(
                    "the corpus digest is `{}`, not the locked `{digest}`; a frozen set is not re-tuned in place",
                    set.digest()
                ),
            });
        }
        let tasks = number_field(&lock, "tasks", &lock_path)?;
        if tasks != u64::try_from(set.len()).unwrap_or(u64::MAX) {
            return Err(ImproveError::Set {
                path: lock_path,
                reason: format!(
                    "the lock names {tasks} task(s) and the corpus holds {}",
                    set.len()
                ),
            });
        }
        let reason = string_field(&lock, "reason", &lock_path)?;
        if reason.trim().is_empty() {
            return Err(ImproveError::Set {
                path: lock_path,
                reason: String::from("the lock has no reason; a freeze without one is unexplained"),
            });
        }
        Ok(Self(set))
    }

    /// The tasks, in id order.
    #[must_use]
    pub fn tasks(&self) -> &[Task] {
        &self.0.tasks
    }

    /// How many tasks the set holds.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether the set is empty, which the loader refuses.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.0.tasks.is_empty()
    }

    /// The set's canonical digest, as the lock records it.
    #[must_use]
    pub fn digest(&self) -> String {
        self.0.digest()
    }

    /// The set's canonical content digest, without the visibility prefix.
    #[must_use]
    pub fn canonical_digest(&self) -> String {
        self.0.canonical()
    }
}

/// The training split, visible to the improver.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Train(Set);

impl Train {
    /// Load the training corpus under `root`.
    ///
    /// # Errors
    ///
    /// [`ImproveError::Set`] when the corpus is malformed and
    /// [`ImproveError::Io`] when it cannot be read.
    pub(crate) fn load(root: &Path) -> Result<Self, ImproveError> {
        let path = root.join(train_file());
        let set = parse_set(&path, Visibility::Train)?;
        if set.len() < MIN_TASKS {
            return Err(ImproveError::Set {
                path,
                reason: format!(
                    "holds {} task(s); a training split needs at least {MIN_TASKS}",
                    set.len()
                ),
            });
        }
        Ok(Self(set))
    }

    /// The tasks, in id order.
    #[must_use]
    pub fn tasks(&self) -> &[Task] {
        &self.0.tasks
    }

    /// How many tasks the set holds.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether the set is empty, which the loader refuses.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.0.tasks.is_empty()
    }

    /// The set's digest, so a candidate can record which training split it came
    /// from.
    #[must_use]
    pub fn digest(&self) -> String {
        self.0.digest()
    }
}

/// Read and validate one corpus document, refusing any visibility but `expected`.
fn parse_set(path: &Path, expected: Visibility) -> Result<Set, ImproveError> {
    let value = read_json(path)?;
    only_keys(&value, &["schema", "visibility", "tasks"], path)?;
    let schema = string_field(&value, "schema", path)?;
    if schema != SET_SCHEMA {
        return Err(ImproveError::Set {
            path: path.to_path_buf(),
            reason: format!("schema is `{schema}`, not `{SET_SCHEMA}`"),
        });
    }
    let visibility = string_field(&value, "visibility", path)?;
    let Some(visibility) = Visibility::parse(visibility) else {
        return Err(ImproveError::Set {
            path: path.to_path_buf(),
            reason: format!("visibility is `{visibility}`; expected `train` or `frozen`"),
        });
    };
    if visibility != expected {
        return Err(ImproveError::Set {
            path: path.to_path_buf(),
            reason: format!(
                "visibility is `{}`; this file must be `{}`",
                visibility.as_str(),
                expected.as_str()
            ),
        });
    }
    let tasks = value
        .get("tasks")
        .and_then(Value::as_array)
        .ok_or_else(|| ImproveError::Set {
            path: path.to_path_buf(),
            reason: String::from("has no `tasks` array"),
        })?;
    if tasks.is_empty() {
        return Err(ImproveError::Set {
            path: path.to_path_buf(),
            reason: String::from("holds no tasks; a set of nothing measures nothing"),
        });
    }
    let mut parsed = Vec::with_capacity(tasks.len());
    let mut seen = BTreeMap::new();
    for task in tasks {
        let task = parse_task(task, path)?;
        if let Some(first) = seen.insert(task.id.clone(), task.clone()) {
            return Err(ImproveError::Set {
                path: path.to_path_buf(),
                reason: format!(
                    "task id `{}` appears twice (`{}` and `{}`)",
                    task.id, first.title, task.title
                ),
            });
        }
        parsed.push(task);
    }
    parsed.sort_by(|left, right| left.id.cmp(&right.id));
    Ok(Set {
        visibility,
        tasks: parsed,
    })
}

/// Parse one task object, refusing unknown keys and malformed paths.
fn parse_task(value: &Value, path: &Path) -> Result<Task, ImproveError> {
    only_keys(value, &["id", "title", "statement", "files", "check"], path)?;
    let id = string_field(value, "id", path)?.to_owned();
    if !valid_id(&id) {
        return Err(ImproveError::Set {
            path: path.to_path_buf(),
            reason: format!("task id `{id}` is not lowercase letters, digits and internal dashes"),
        });
    }
    let title = string_field(value, "title", path)?.to_owned();
    if title.trim().is_empty() {
        return Err(ImproveError::Set {
            path: path.to_path_buf(),
            reason: format!("task `{id}` has no title"),
        });
    }
    let statement = string_field(value, "statement", path)?.to_owned();
    if statement.trim().is_empty() {
        return Err(ImproveError::Set {
            path: path.to_path_buf(),
            reason: format!("task `{id}` has no statement"),
        });
    }
    let files = value
        .get("files")
        .and_then(Value::as_array)
        .ok_or_else(|| ImproveError::Set {
            path: path.to_path_buf(),
            reason: format!("task `{id}` has no `files` array"),
        })?;
    let mut seeds: Vec<(String, String)> = Vec::with_capacity(files.len());
    for file in files {
        only_keys(file, &["path", "contents"], path)?;
        let file_path =
            check_path(string_field(file, "path", path)?).map_err(|refusal| ImproveError::Set {
                path: path.to_path_buf(),
                reason: format!("task `{id}`: {refusal}"),
            })?;
        let contents = string_field(file, "contents", path)?.to_owned();
        if seeds.iter().any(|(seen, _)| seen == &file_path) {
            return Err(ImproveError::Set {
                path: path.to_path_buf(),
                reason: format!("task `{id}` seeds `{file_path}` twice"),
            });
        }
        seeds.push((file_path, contents));
    }
    seeds.sort_by(|left, right| left.0.cmp(&right.0));
    let check = parse_check(
        value.get("check").ok_or_else(|| ImproveError::Set {
            path: path.to_path_buf(),
            reason: format!("task `{id}` has no `check`"),
        })?,
        path,
        &id,
    )?;
    Ok(Task {
        id,
        title,
        statement,
        files: seeds,
        check,
    })
}

/// Parse one check object, which is a closed kind plus its path and contents.
fn parse_check(value: &Value, path: &Path, task: &str) -> Result<Check, ImproveError> {
    let kind = string_field(value, "kind", path)?;
    let check = match kind {
        "file-equals" => {
            only_keys(value, &["kind", "path", "contents"], path)?;
            let target = check_path(string_field(value, "path", path)?).map_err(|refusal| {
                ImproveError::Set {
                    path: path.to_path_buf(),
                    reason: format!("task `{task}`: {refusal}"),
                }
            })?;
            let contents = string_field(value, "contents", path)?.to_owned();
            Check {
                path: target,
                contents: Some(contents),
            }
        }
        "file-absent" => {
            only_keys(value, &["kind", "path"], path)?;
            let target = check_path(string_field(value, "path", path)?).map_err(|refusal| {
                ImproveError::Set {
                    path: path.to_path_buf(),
                    reason: format!("task `{task}`: {refusal}"),
                }
            })?;
            Check {
                path: target,
                contents: None,
            }
        }
        other => {
            return Err(ImproveError::Set {
                path: path.to_path_buf(),
                reason: format!(
                    "task `{task}` names check `{other}`; this build reads `file-equals` and `file-absent`"
                ),
            });
        }
    };
    Ok(check)
}

/// Whether an id is safe as a directory name and stable in a report.
fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        && !id.starts_with('-')
        && !id.ends_with('-')
}

/// Check a task's relative path and return it as a string.
fn check_path(path: &str) -> Result<String, Refusal> {
    if path.trim().is_empty() {
        return Err(Refusal::BadPath {
            path: path.to_owned(),
            reason: String::from("the path is empty"),
        });
    }
    let candidate = Path::new(path);
    if candidate.is_absolute() {
        return Err(Refusal::BadPath {
            path: path.to_owned(),
            reason: String::from("the path is absolute"),
        });
    }
    for component in candidate.components() {
        match component {
            Component::Normal(_) => {}
            Component::CurDir
            | Component::ParentDir
            | Component::RootDir
            | Component::Prefix(_) => {
                return Err(Refusal::BadPath {
                    path: path.to_owned(),
                    reason: String::from("the path must be relative and stay inside the workspace"),
                });
            }
        }
    }
    Ok(path.to_owned())
}

/// Read a JSON document, mapping a parse failure to the set error.
fn read_json(path: &Path) -> Result<Value, ImproveError> {
    let text = fs::read_to_string(path).map_err(|source| ImproveError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    serde_json::from_str(&text).map_err(|error| ImproveError::Set {
        path: path.to_path_buf(),
        reason: error.to_string(),
    })
}

/// Refuse an object with a key this build does not read.
fn only_keys(value: &Value, allowed: &[&str], path: &Path) -> Result<(), ImproveError> {
    let object = value.as_object().ok_or_else(|| ImproveError::Set {
        path: path.to_path_buf(),
        reason: String::from("is not a JSON object"),
    })?;
    for key in object.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(ImproveError::Set {
                path: path.to_path_buf(),
                reason: format!("has unknown key `{key}`"),
            });
        }
    }
    Ok(())
}

/// A required string field.
fn string_field<'a>(value: &'a Value, name: &str, path: &Path) -> Result<&'a str, ImproveError> {
    value
        .get(name)
        .and_then(Value::as_str)
        .ok_or_else(|| ImproveError::Set {
            path: path.to_path_buf(),
            reason: format!("has no string `{name}`"),
        })
}

/// A required unsigned field.
fn number_field(value: &Value, name: &str, path: &Path) -> Result<u64, ImproveError> {
    value
        .get(name)
        .and_then(Value::as_u64)
        .ok_or_else(|| ImproveError::Set {
            path: path.to_path_buf(),
            reason: format!("has no numeric `{name}`"),
        })
}
