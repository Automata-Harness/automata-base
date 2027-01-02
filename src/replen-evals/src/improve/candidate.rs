//! The candidate: a typed diff, never prose.
//!
//! A candidate is one of five changes: a prompt edit, a skill edit, a new agent
//! declaration, a brief-template edit, or a configuration change. Each names a
//! closed target family, not a path, so the type cannot express the three
//! changes an optimiser must never make: a change to a gate, to a sealed
//! transition, or to the frozen set. The measurement is the ruler, and an
//! optimiser may not edit its own ruler.
//!
//! # The door does not exist
//!
//! There is no `Target::Path(String)` and no `Edit::at(path, ..)`. A candidate
//! names [`TextTarget::Prompt`], [`TextTarget::Skill`], [`TextTarget::Brief`] or
//! [`TextTarget::Config`], and the path is derived from that variant. The two
//! `compile_fail` doctests below are the proof that the string form does not
//! compile:
//!
//! ```compile_fail,E0599
//! use replen_base::replen_evals::improve::TextTarget;
//!
//! // There is no `Gate` variant to write down.
//! let target = TextTarget::Gate(String::from("scripts/gates/offline.sh"));
//! # let _ = target;
//! ```
//!
//! ```compile_fail,E0599
//! use replen_base::replen_evals::improve::{PromptEdit, TextTarget};
//!
//! // And no constructor takes a path: a target is a family, never a path.
//! let edit = PromptEdit::at("prompts/implementer.md", "old", "new");
//! # let _ = edit;
//! ```
//!
//! A skill id is validated as a directory name and a skill module as a plain
//! filename, so `../../scripts/gates/offline.sh` cannot become a skill path
//! either. [`AgentDeclaration`] is structured rather than textual: it names a
//! new role with the same `Invocation` and one of the five shipped authority
//! profiles (A6.1, A6.12), so it cannot widen an existing grant. A textual diff
//! to the role table could; that is why it is not a text edit.
//!
//! # What a candidate carries
//!
//! A summary that is a legal commit subject, a rationale, at least one defect
//! ledger entry it came from, and at least one proposal. A proposal with no
//! ledger evidence is a guess, and the analyst's whole rule is that a finding
//! without evidence is not a finding; the candidate inherits that rule.
//!
//! # The agent declaration has no applier here
//!
//! The role table is Rust source in `replen-roles`, and a text diff to it could
//! widen a grant. The typed declaration records the intent for that crate's
//! applier; this item's landing refuses it by name rather than writing a file it
//! would have to hand-edit. Refusing is honest; a broadened diff is not.

use crate::replen_core::WORKSPACE_MARKER;
use crate::replen_evals::improve::Refusal;

/// The brief template a [`BriefEdit`] changes.
const BRIEF_FILE: &str = "scripts/coord/brief.py";

/// The longest summary, in bytes.
///
/// `chore(improve): ` is sixteen bytes, and the commit-subject limit is 72, so
/// 54 is the largest summary that keeps the subject legal. The constructor
/// refuses anything longer instead of truncating it: a silently shortened
/// summary is a commit message nobody wrote.
pub const MAX_SUMMARY: usize = 54;

/// The five prompts a candidate may edit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PromptFile {
    /// `prompts/implementer.md`.
    Implementer,
    /// `prompts/reviewer.md`.
    Reviewer,
    /// `prompts/plan.md`.
    Plan,
    /// `prompts/orchestrator.md`.
    Orchestrator,
    /// `prompts/mentor.md`.
    Mentor,
}

impl PromptFile {
    /// Every prompt, in the order they ship.
    pub const ALL: [Self; 5] = [
        Self::Implementer,
        Self::Reviewer,
        Self::Plan,
        Self::Orchestrator,
        Self::Mentor,
    ];

    /// The name the file and a report use.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Implementer => "implementer",
            Self::Reviewer => "reviewer",
            Self::Plan => "plan",
            Self::Orchestrator => "orchestrator",
            Self::Mentor => "mentor",
        }
    }

    /// The prompt a name spells, if any.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|file| file.as_str() == text)
    }

    /// The committed file this role's prompt is read from.
    #[must_use]
    pub fn path(self) -> String {
        format!("prompts/{}.md", self.as_str())
    }
}

/// A skill directory name.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SkillId(String);

impl SkillId {
    /// Validate `id` as a skill directory name.
    ///
    /// # Errors
    ///
    /// [`Refusal::BadSkillId`] when it is empty, longer than 64 bytes, or
    /// contains anything but lowercase letters, digits and internal dashes.
    pub fn parse(id: &str) -> Result<Self, Refusal> {
        let valid = !id.is_empty()
            && id.len() <= 64
            && id
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
            && !id.starts_with('-')
            && !id.ends_with('-');
        if valid {
            Ok(Self(id.to_owned()))
        } else {
            Err(Refusal::BadSkillId { id: id.to_owned() })
        }
    }

    /// The directory name.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A file inside a skill directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SkillFile {
    /// The `SKILL.toml` manifest.
    Manifest,
    /// A module file, such as `probe.py`.
    Module(SkillModule),
}

impl SkillFile {
    /// The file's name inside the skill directory.
    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            Self::Manifest => "SKILL.toml",
            Self::Module(module) => module.as_str(),
        }
    }
}

/// A skill module filename.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillModule(String);

impl SkillModule {
    /// Validate `name` as a module filename under a skill directory.
    ///
    /// The name is a single path component and must end in `.py`. A module that
    /// could climb out of the skill directory is refused by construction.
    ///
    /// # Errors
    ///
    /// [`Refusal::BadModule`] when the name is empty, contains a separator or
    /// does not end in `.py`.
    pub fn parse(name: &str) -> Result<Self, Refusal> {
        let extension_is_python = std::path::Path::new(name)
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("py"));
        let valid = !name.is_empty()
            && name.len() <= 128
            && extension_is_python
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
            && !name.starts_with('.');
        if valid {
            Ok(Self(name.to_owned()))
        } else {
            Err(Refusal::BadModule {
                name: name.to_owned(),
            })
        }
    }

    /// The module's filename.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Which file of which skill a candidate edits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillTarget {
    id: SkillId,
    file: SkillFile,
}

impl SkillTarget {
    /// A target at `file` inside the skill `id`.
    #[must_use]
    pub const fn new(id: SkillId, file: SkillFile) -> Self {
        Self { id, file }
    }

    /// The skill's directory name.
    #[must_use]
    pub const fn id(&self) -> &SkillId {
        &self.id
    }

    /// The file inside the skill.
    #[must_use]
    pub const fn file(&self) -> &SkillFile {
        &self.file
    }

    /// The committed path this target names.
    #[must_use]
    pub fn path(&self) -> String {
        format!(
            "{WORKSPACE_MARKER}/skills/{}/{}",
            self.id.as_str(),
            self.file.name()
        )
    }
}

/// The item kinds a brief-template edit may name.
///
/// The list is `scripts/coord/brief.py`'s section set and A6.13's kind set; a
/// kind is a closed vocabulary, not a free string, so a candidate cannot invent
/// a section that the brief generator would never print.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    /// New behaviour.
    Implement,
    /// A defect in merged code.
    Fix,
    /// Coverage of an existing property.
    Test,
    /// A document that is wrong.
    Docs,
    /// Verify landed work.
    Audit,
    /// A merge that did not apply.
    Conflict,
    /// A schema or format change.
    Migrate,
    /// A parent item.
    Epic,
}

impl Kind {
    /// Every kind, in the order the board prints them.
    pub const ALL: [Self; 8] = [
        Self::Implement,
        Self::Fix,
        Self::Test,
        Self::Docs,
        Self::Audit,
        Self::Conflict,
        Self::Migrate,
        Self::Epic,
    ];

    /// The name the board and the brief use.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Implement => "implement",
            Self::Fix => "fix",
            Self::Test => "test",
            Self::Docs => "docs",
            Self::Audit => "audit",
            Self::Conflict => "conflict",
            Self::Migrate => "migrate",
            Self::Epic => "epic",
        }
    }

    /// The kind a name spells, if any.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == text)
    }

    /// The line `scripts/coord/brief.py` starts this kind's section with.
    ///
    /// `BriefEdit` requires the marker in both texts, so a candidate that says
    /// it changes the `fix` section cannot be a change to a file that never
    /// names that section. It is a guardrail, not a section parser: the landing
    /// still applies the whole-file text edit, and the reviewer reads the diff.
    #[must_use]
    pub fn section_marker(self) -> String {
        format!("## What kind of work this is: `{}`", self.as_str())
    }
}

/// The configuration settings a candidate may change.
///
/// Scalar, agent-tuning settings only. The permission mode, the gate steps, the
/// git policy and the coverage floor are absent on purpose: a loop that can
/// widen a grant or loosen the evidence a merge needs is not measuring an
/// instruction change. A [`ConfigEdit`] carries no file text: it names one of
/// these keys and a value, so it cannot rewrite another key beside it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Setting {
    /// `tools.default_timeout_ms`.
    ToolTimeout,
    /// `tools.max_output_bytes`.
    ToolMaxOutput,
    /// `providers.timeout_ms`.
    ProviderTimeout,
    /// `providers.max_retries`.
    ProviderRetries,
}

impl Setting {
    /// Every setting a candidate may name.
    pub const ALL: [Self; 4] = [
        Self::ToolTimeout,
        Self::ToolMaxOutput,
        Self::ProviderTimeout,
        Self::ProviderRetries,
    ];

    /// The dotted key in `workspace.toml` and `defaults.toml`.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::ToolTimeout => "tools.default_timeout_ms",
            Self::ToolMaxOutput => "tools.max_output_bytes",
            Self::ProviderTimeout => "providers.timeout_ms",
            Self::ProviderRetries => "providers.max_retries",
        }
    }

    /// The table and leaf `workspace.toml` holds the key in.
    #[must_use]
    pub const fn parts(self) -> (&'static str, &'static str) {
        match self {
            Self::ToolTimeout => ("tools", "default_timeout_ms"),
            Self::ToolMaxOutput => ("tools", "max_output_bytes"),
            Self::ProviderTimeout => ("providers", "timeout_ms"),
            Self::ProviderRetries => ("providers", "max_retries"),
        }
    }

    /// The setting a key spells, if any.
    #[must_use]
    pub fn parse(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|setting| setting.key() == key)
    }
}

/// The closed set of textual targets a candidate may name.
///
/// This is the type that makes the frozen set, the gates and the sealed
/// transitions unexpressible. There is no variant whose path can be any of
/// them, and the path is derived from the variant rather than supplied beside
/// it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TextTarget {
    /// One role's prompt.
    Prompt(PromptFile),
    /// One file of one skill.
    Skill(SkillTarget),
    /// The brief template for one item kind.
    Brief(Kind),
    /// One configuration setting in `workspace.toml`.
    Config(Setting),
}

impl TextTarget {
    /// Every shape of textual target, for a caller that audits the reach.
    ///
    /// One instance per prompt, one per brief kind, one per setting and one
    /// skill manifest; the list exists so the "cannot name a gate" test can
    /// enumerate the whole reach rather than trust the match arms.
    #[must_use]
    pub fn all() -> Vec<Self> {
        let mut targets: Vec<Self> = PromptFile::ALL.into_iter().map(Self::Prompt).collect();
        targets.extend(Kind::ALL.into_iter().map(Self::Brief));
        targets.extend(Setting::ALL.into_iter().map(Self::Config));
        let skill = SkillId::parse("sample").unwrap_or_else(|_| unreachable_skill());
        targets.push(Self::Skill(SkillTarget::new(skill, SkillFile::Manifest)));
        targets
    }

    /// The committed path the target names.
    #[must_use]
    pub fn path(&self) -> String {
        match self {
            Self::Prompt(prompt) => prompt.path(),
            Self::Skill(skill) => skill.path(),
            Self::Brief(_) => String::from(BRIEF_FILE),
            Self::Config(_) => format!("{WORKSPACE_MARKER}/workspace.toml"),
        }
    }

    /// The one-word category a report and a commit subject use.
    #[must_use]
    pub const fn category(&self) -> &'static str {
        match self {
            Self::Prompt(_) => "prompt",
            Self::Skill(_) => "skill",
            Self::Brief(_) => "brief",
            Self::Config(_) => "config",
        }
    }

    /// The setting this target edits, when it edits one.
    #[must_use]
    pub const fn setting(&self) -> Option<Setting> {
        match self {
            Self::Config(setting) => Some(*setting),
            _ => None,
        }
    }
}

/// `SkillId::parse("sample")` cannot fail; this keeps [`TextTarget::all`]
/// panic-free without an `unwrap`.
fn unreachable_skill() -> SkillId {
    SkillId(String::from("sample"))
}

/// A prompt edit: one role's prompt, with the before and after.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PromptEdit {
    role: PromptFile,
    before: String,
    after: String,
}

impl PromptEdit {
    /// An edit to `role`'s prompt from `before` to `after`.
    ///
    /// # Errors
    ///
    /// [`Refusal::EmptyAfter`] when `after` is empty and [`Refusal::Unchanged`]
    /// when the two texts are equal.
    pub fn new(
        role: PromptFile,
        before: impl Into<String>,
        after: impl Into<String>,
    ) -> Result<Self, Refusal> {
        let before = before.into();
        let after = after.into();
        validate_edit(&role.path(), &before, &after)?;
        Ok(Self {
            role,
            before,
            after,
        })
    }

    /// The role whose prompt changes.
    #[must_use]
    pub const fn role(&self) -> PromptFile {
        self.role
    }

    /// The text before the change.
    #[must_use]
    pub fn before(&self) -> &str {
        &self.before
    }

    /// The text after the change.
    #[must_use]
    pub fn after(&self) -> &str {
        &self.after
    }
}

/// A skill edit: one file inside one skill directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillEdit {
    target: SkillTarget,
    before: String,
    after: String,
}

impl SkillEdit {
    /// An edit to `target` from `before` to `after`.
    ///
    /// A manifest edit may amend the skill, but it may not change the
    /// `[permissions]` table. That table is what the worker's sandbox profile is
    /// built from (`replen_cli`'s `worker_profile` grants the declared paths), so a
    /// candidate that could add `write:<marker>/improve/frozen/**` would hand the
    /// module the frozen set at `open()` time, where no broker sees it. The
    /// check is a section comparison rather than a TOML parse because this crate
    /// has no TOML dependency and because the rule is the whole table, not one
    /// key: a narrowing and a widening are both refused, so the candidate's
    /// reach is exactly the skill's existing reach. A new skill may declare
    /// nothing in `[permissions]`; a declaration is a grant, and an improver may
    /// not create one.
    ///
    /// A module edit needs no such check: the module cannot change the table the
    /// profile is built from, so arbitrary Python in the module is confined by
    /// the existing declaration (and by the broker for its `ai.fs` calls). The
    /// type does not inspect the Python, and does not claim to.
    ///
    /// # Errors
    ///
    /// [`Refusal::EmptyAfter`] when `after` is empty, [`Refusal::Unchanged`]
    /// when the two texts are equal, and [`Refusal::PermissionChange`] when a
    /// manifest edit changes the `[permissions]` section.
    pub fn new(
        target: SkillTarget,
        before: impl Into<String>,
        after: impl Into<String>,
    ) -> Result<Self, Refusal> {
        let before = before.into();
        let after = after.into();
        let path = target.path();
        validate_edit(&path, &before, &after)?;
        if matches!(target.file(), SkillFile::Manifest)
            && permissions_section(&before) != permissions_section(&after)
        {
            return Err(Refusal::PermissionChange { path });
        }
        Ok(Self {
            target,
            before,
            after,
        })
    }

    /// The file the edit changes.
    #[must_use]
    pub const fn target(&self) -> &SkillTarget {
        &self.target
    }

    /// The text before the change.
    #[must_use]
    pub fn before(&self) -> &str {
        &self.before
    }

    /// The text after the change.
    #[must_use]
    pub fn after(&self) -> &str {
        &self.after
    }
}

/// A brief-template edit for one item kind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BriefEdit {
    kind: Kind,
    before: String,
    after: String,
}

impl BriefEdit {
    /// An edit to the `kind` section from `before` to `after`.
    ///
    /// The kind is not decoration: both texts must name its section marker, so
    /// a candidate that claims to change the `fix` section cannot be an edit to
    /// a file where that section does not appear. The edit is still applied as
    /// a whole-file text edit, because `brief.py` is Python and this crate has
    /// no parser for it; the marker check is the part a type can hold.
    ///
    /// # Errors
    ///
    /// [`Refusal::EmptyAfter`] when `after` is empty, [`Refusal::Unchanged`]
    /// when the two texts are equal, and [`Refusal::BadBriefSection`] when a
    /// text does not name `kind`'s section.
    pub fn new(
        kind: Kind,
        before: impl Into<String>,
        after: impl Into<String>,
    ) -> Result<Self, Refusal> {
        let before = before.into();
        let after = after.into();
        validate_edit(BRIEF_FILE, &before, &after)?;
        let marker = kind.section_marker();
        if !before.contains(&marker) || !after.contains(&marker) {
            return Err(Refusal::BadBriefSection {
                kind: kind.as_str().to_owned(),
            });
        }
        Ok(Self {
            kind,
            before,
            after,
        })
    }

    /// The kind whose brief section changes.
    #[must_use]
    pub const fn kind(&self) -> Kind {
        self.kind
    }

    /// The text before the change.
    #[must_use]
    pub fn before(&self) -> &str {
        &self.before
    }

    /// The text after the change.
    #[must_use]
    pub fn after(&self) -> &str {
        &self.after
    }
}

/// A configuration change with its setting and default.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigEdit {
    setting: Setting,
    default: String,
    value: String,
}

impl ConfigEdit {
    /// A change to `setting` from its built-in `default` to `value`.
    ///
    /// The edit carries a key and a value, not a file: [`Self::apply`] writes
    /// that one leaf under its table and leaves every other line of
    /// `workspace.toml` untouched. That is what stops a configuration proposal
    /// from widening `[permissions]` while claiming to change a timeout, which a
    /// whole-file diff would allow.
    ///
    /// # Errors
    ///
    /// [`Refusal::BadValue`] when `value` is empty, contains a newline or a
    /// comment marker, [`Refusal::BadValue`] when `default` is empty, and
    /// [`Refusal::Unchanged`] when `value == default`.
    pub fn new(
        setting: Setting,
        default: impl Into<String>,
        value: impl Into<String>,
    ) -> Result<Self, Refusal> {
        let default = default.into();
        let value = value.into();
        if default.trim().is_empty() {
            return Err(Refusal::BadValue {
                value: default,
                reason: String::from("the default is empty"),
            });
        }
        validate_config_value(&value)?;
        if value == default {
            return Err(Refusal::Unchanged {
                path: crate::replen_evals::improve::config_file(),
            });
        }
        Ok(Self {
            setting,
            default,
            value,
        })
    }

    /// The setting the change names.
    #[must_use]
    pub const fn setting(&self) -> Setting {
        self.setting
    }

    /// The built-in default the change started from.
    #[must_use]
    pub fn default_value(&self) -> &str {
        &self.default
    }

    /// The value the change writes.
    #[must_use]
    pub fn value(&self) -> &str {
        &self.value
    }

    /// Apply the change to the current `workspace.toml` text.
    ///
    /// The leaf is replaced when it is present and still holds `default`; an
    /// operator override is a drift refusal, not a silent overwrite. When the
    /// leaf is absent it is inserted under its table, and the table is appended
    /// when the file has none.
    ///
    /// # Errors
    ///
    /// [`Refusal::Drift`] when the current leaf differs from `default`.
    pub fn apply(&self, current: &str) -> Result<String, Refusal> {
        let (table, leaf) = self.setting.parts();
        let header = format!("[{table}]");
        let mut lines: Vec<String> = current.lines().map(str::to_owned).collect();
        let mut in_table = false;
        let mut table_start = None;
        let mut table_end = None;
        let mut found = None;
        for (index, line) in lines.iter().enumerate() {
            let trimmed = line.trim();
            if trimmed.starts_with('[') && trimmed.ends_with(']') {
                in_table = trimmed == header;
                if in_table {
                    table_start = Some(index);
                    table_end = Some(index);
                }
                continue;
            }
            if !in_table {
                continue;
            }
            if !trimmed.is_empty() && !trimmed.starts_with('#') {
                table_end = Some(index);
            }
            if found.is_none()
                && let Some((key, value)) = trimmed.split_once('=')
                && key.trim() == leaf
            {
                found = Some((index, value.trim().to_owned()));
            }
        }
        if let Some((index, value)) = found {
            if value != self.default {
                return Err(Refusal::Drift {
                    path: crate::replen_evals::improve::config_file(),
                });
            }
            lines[index] = format!("{leaf} = {}", self.value);
        } else if let Some(start) = table_start {
            let insert = table_end.map_or(start + 1, |end| end + 1);
            lines.insert(insert, format!("{leaf} = {}", self.value));
        } else {
            if lines.last().is_some_and(|line| !line.trim().is_empty()) {
                lines.push(String::new());
            }
            lines.push(header);
            lines.push(format!("{leaf} = {}", self.value));
        }
        let mut text = lines.join("\n");
        text.push('\n');
        Ok(text)
    }
}

#[cfg(test)]
mod tests {
    use super::Setting;

    #[test]
    fn improve_setting_parts_match_the_dotted_key() {
        for setting in Setting::ALL {
            let (table, leaf) = setting.parts();
            assert_eq!(setting.key(), format!("{table}.{leaf}"));
        }
    }
}

/// Validate a raw TOML scalar a configuration edit may write.
fn validate_config_value(value: &str) -> Result<(), Refusal> {
    if value.trim().is_empty() {
        return Err(Refusal::BadValue {
            value: value.to_owned(),
            reason: String::from("the value is empty"),
        });
    }
    if value.contains('\n') || value.contains('\r') {
        return Err(Refusal::BadValue {
            value: value.to_owned(),
            reason: String::from("the value contains a newline"),
        });
    }
    if value.contains('#') {
        return Err(Refusal::BadValue {
            value: value.to_owned(),
            reason: String::from("the value contains a comment marker"),
        });
    }
    Ok(())
}

/// A role id a new agent declaration names.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RoleName(String);

impl RoleName {
    /// Validate `id` as a role id and refuse one of the five shipped roles.
    ///
    /// # Errors
    ///
    /// [`Refusal::BadRole`] when it is not a lowercase kebab-case name, and
    /// [`Refusal::RoleExists`] when it names a role the tree already ships.
    pub fn parse(id: &str) -> Result<Self, Refusal> {
        let valid = !id.is_empty()
            && id.len() <= 32
            && id
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
            && !id.starts_with('-')
            && !id.ends_with('-');
        if !valid {
            return Err(Refusal::BadRole { id: id.to_owned() });
        }
        if PromptFile::parse(id).is_some() {
            return Err(Refusal::RoleExists { id: id.to_owned() });
        }
        Ok(Self(id.to_owned()))
    }

    /// The role id.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Where a role may be invoked (A6.12).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Invocation {
    /// The session's own agent.
    Main,
    /// Only ever spawned by another agent.
    Subagent,
    /// Either.
    Both,
}

impl Invocation {
    /// The name the role declaration uses.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Main => "main",
            Self::Subagent => "subagent",
            Self::Both => "both",
        }
    }

    /// The mode a name spells, if any.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "main" => Some(Self::Main),
            "subagent" => Some(Self::Subagent),
            "both" => Some(Self::Both),
            _ => None,
        }
    }
}

/// One of the shipped authority profiles a new role may reuse.
///
/// A declaration names an existing profile rather than a grant set, so the
/// candidate type cannot widen a grant. Adding a genuinely new authority is a
/// change to A6.1's crate and a human decision, not an optimisation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthorityProfile {
    /// The plan agent's read set and plan write.
    Plan,
    /// The orchestrator's transition and spawn set.
    Orchestrator,
    /// The implementer's own-worktree write set.
    Implementer,
    /// The reviewer's read-only grant.
    Reviewer,
    /// The mentor's read-only grant.
    Mentor,
}

impl AuthorityProfile {
    /// The profile a name spells, if any.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "plan" => Some(Self::Plan),
            "orchestrator" => Some(Self::Orchestrator),
            "implementer" => Some(Self::Implementer),
            "reviewer" => Some(Self::Reviewer),
            "mentor" => Some(Self::Mentor),
            _ => None,
        }
    }

    /// The name a report uses.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Plan => "plan",
            Self::Orchestrator => "orchestrator",
            Self::Implementer => "implementer",
            Self::Reviewer => "reviewer",
            Self::Mentor => "mentor",
        }
    }
}

/// A new agent declaration: an id, where it may be invoked, and which shipped
/// authority profile it reuses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentDeclaration {
    id: RoleName,
    invocation: Invocation,
    authority: AuthorityProfile,
}

impl AgentDeclaration {
    /// A declaration for the new role `id`.
    #[must_use]
    pub const fn new(id: RoleName, invocation: Invocation, authority: AuthorityProfile) -> Self {
        Self {
            id,
            invocation,
            authority,
        }
    }

    /// The new role's id.
    #[must_use]
    pub const fn id(&self) -> &RoleName {
        &self.id
    }

    /// Where the role may be invoked.
    #[must_use]
    pub const fn invocation(&self) -> Invocation {
        self.invocation
    }

    /// The shipped authority profile it reuses.
    #[must_use]
    pub const fn authority(&self) -> AuthorityProfile {
        self.authority
    }

    /// The file the role crate's applier would edit.
    ///
    /// This build has no such applier, so a declaration is expressible but not
    /// landable; the landing code refuses it by name. The path is
    /// here so the "a candidate cannot name a protected path" test can include
    /// the declaration's reach.
    #[must_use]
    pub const fn declaration_path(&self) -> &'static str {
        "crates/replen-roles/src/role.rs"
    }

    /// The declaration as a report line.
    #[must_use]
    pub fn render(&self) -> String {
        format!(
            "role {} invocation={} authority={}",
            self.id.as_str(),
            self.invocation.as_str(),
            self.authority.as_str()
        )
    }
}

/// One change a candidate proposes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Proposal {
    /// A prompt edit.
    Prompt(PromptEdit),
    /// A skill edit.
    Skill(SkillEdit),
    /// A brief-template edit.
    Brief(BriefEdit),
    /// A configuration change.
    Config(ConfigEdit),
    /// A new agent declaration.
    Agent(AgentDeclaration),
}

impl Proposal {
    /// The textual target this proposal names, if it is a text edit.
    #[must_use]
    pub fn text_target(&self) -> Option<TextTarget> {
        match self {
            Self::Prompt(edit) => Some(TextTarget::Prompt(edit.role())),
            Self::Skill(edit) => Some(TextTarget::Skill(edit.target().clone())),
            Self::Brief(edit) => Some(TextTarget::Brief(edit.kind())),
            Self::Config(edit) => Some(TextTarget::Config(edit.setting())),
            Self::Agent(_) => None,
        }
    }

    /// The one-word category a commit subject uses.
    #[must_use]
    pub const fn category(&self) -> &'static str {
        match self {
            Self::Prompt(_) => "prompt",
            Self::Skill(_) => "skill",
            Self::Brief(_) => "brief",
            Self::Config(_) => "config",
            Self::Agent(_) => "agent",
        }
    }

    /// The file the proposal changes, when it changes one.
    #[must_use]
    pub fn path(&self) -> Option<String> {
        match self {
            Self::Prompt(edit) => Some(edit.role().path()),
            Self::Skill(edit) => Some(edit.target().path()),
            Self::Brief(_) => Some(String::from(BRIEF_FILE)),
            Self::Config(_) => Some(crate::replen_evals::improve::config_file()),
            Self::Agent(declaration) => Some(declaration.declaration_path().to_owned()),
        }
    }

    /// The text before the change, when the proposal is a text edit.
    #[must_use]
    pub fn before(&self) -> Option<&str> {
        match self {
            Self::Prompt(edit) => Some(edit.before()),
            Self::Skill(edit) => Some(edit.before()),
            Self::Brief(edit) => Some(edit.before()),
            Self::Config(_) | Self::Agent(_) => None,
        }
    }

    /// The text after the change, when the proposal is a text edit.
    #[must_use]
    pub fn after(&self) -> Option<&str> {
        match self {
            Self::Prompt(edit) => Some(edit.after()),
            Self::Skill(edit) => Some(edit.after()),
            Self::Brief(edit) => Some(edit.after()),
            Self::Config(_) | Self::Agent(_) => None,
        }
    }

    /// The new file text this proposal writes, after checking it applies.
    ///
    /// A text edit refuses when the file no longer holds `before`; a
    /// configuration edit refuses when its leaf no longer holds the default;
    /// an agent declaration is not landable in this build.
    ///
    /// # Errors
    ///
    /// [`Refusal::Drift`] for a stale edit and [`Refusal::AgentDeclaration`] for
    /// a declaration.
    pub fn apply_to(&self, current: &str) -> Result<Option<String>, Refusal> {
        match self {
            Self::Prompt(edit) => {
                text_edit(edit.before(), edit.after(), current, &edit.role().path())
            }
            Self::Skill(edit) => {
                text_edit(edit.before(), edit.after(), current, &edit.target().path())
            }
            Self::Brief(edit) => text_edit(edit.before(), edit.after(), current, BRIEF_FILE),
            Self::Config(edit) => Ok(Some(edit.apply(current)?)),
            Self::Agent(_) => Err(Refusal::AgentDeclaration),
        }
    }
}

/// A candidate: a summary, a rationale, its ledger evidence and its proposals.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    summary: String,
    rationale: String,
    evidence: Vec<String>,
    proposals: Vec<Proposal>,
}

impl Candidate {
    /// Build a candidate.
    ///
    /// # Errors
    ///
    /// [`Refusal::BadSummary`] when the summary is empty, longer than
    /// `MAX_SUMMARY`, contains a newline, starts with an uppercase letter or
    /// ends with a period; [`Refusal::NoEvidence`] when `evidence` is empty and
    /// [`Refusal::NoProposals`] when `proposals` is empty.
    pub fn new(
        summary: impl Into<String>,
        rationale: impl Into<String>,
        evidence: &[String],
        proposals: Vec<Proposal>,
    ) -> Result<Self, Refusal> {
        let summary = summary.into();
        validate_summary(&summary)?;
        let rationale = rationale.into();
        if rationale.trim().is_empty() {
            return Err(Refusal::NoRationale);
        }
        let mut seen = Vec::new();
        for id in evidence {
            if id.trim().is_empty() {
                return Err(Refusal::NoEvidence);
            }
            if !seen.contains(id) {
                seen.push(id.clone());
            }
        }
        if seen.is_empty() {
            return Err(Refusal::NoEvidence);
        }
        if proposals.is_empty() {
            return Err(Refusal::NoProposals);
        }
        Ok(Self {
            summary,
            rationale,
            evidence: seen,
            proposals,
        })
    }

    /// The one-sentence summary, which becomes the commit subject.
    #[must_use]
    pub fn summary(&self) -> &str {
        &self.summary
    }

    /// Why the candidate should be tried.
    #[must_use]
    pub fn rationale(&self) -> &str {
        &self.rationale
    }

    /// The ledger entries the candidate cites.
    #[must_use]
    pub fn evidence(&self) -> &[String] {
        &self.evidence
    }

    /// The changes the candidate proposes.
    #[must_use]
    pub fn proposals(&self) -> &[Proposal] {
        &self.proposals
    }

    /// The commit scope: the one category when the proposals share one, or
    /// `mixed`.
    #[must_use]
    pub fn scope(&self) -> &'static str {
        let mut categories = self.proposals.iter().map(Proposal::category);
        let Some(first) = categories.next() else {
            return "mixed";
        };
        if categories.all(|category| category == first) {
            first
        } else {
            "mixed"
        }
    }

    /// The digest a tester records for this side of a comparison.
    #[must_use]
    pub fn digest(&self) -> String {
        let mut parts = vec![self.summary.clone(), self.rationale.clone()];
        parts.extend(self.evidence.iter().cloned());
        for proposal in &self.proposals {
            parts.push(proposal.category().to_owned());
            if let Some(path) = proposal.path() {
                parts.push(path);
            }
            if let Some(before) = proposal.before() {
                parts.push(before.to_owned());
            }
            if let Some(after) = proposal.after() {
                parts.push(after.to_owned());
            }
            if let Proposal::Config(edit) = proposal {
                parts.push(edit.setting().key().to_owned());
                parts.push(edit.default_value().to_owned());
                parts.push(edit.value().to_owned());
            }
            if let Proposal::Agent(declaration) = proposal {
                parts.push(declaration.render());
            }
        }
        crate::replen_evals::improve::seal(parts.iter().map(String::as_str))
    }

    /// The files this candidate would change, in proposal order.
    #[must_use]
    pub fn paths(&self) -> Vec<String> {
        self.proposals.iter().filter_map(Proposal::path).collect()
    }
}

/// Apply a text edit, refusing a `before` that no longer matches.
fn text_edit(
    before: &str,
    after: &str,
    current: &str,
    path: &str,
) -> Result<Option<String>, Refusal> {
    if current != before {
        return Err(Refusal::Drift {
            path: path.to_owned(),
        });
    }
    Ok(Some(after.to_owned()))
}

/// Validate a summary as a commit subject.
fn validate_summary(summary: &str) -> Result<(), Refusal> {
    if summary.trim().is_empty() {
        return Err(Refusal::BadSummary {
            summary: summary.to_owned(),
            reason: String::from("it is empty"),
        });
    }
    if summary.len() > MAX_SUMMARY {
        return Err(Refusal::BadSummary {
            summary: summary.to_owned(),
            reason: format!("it is longer than {MAX_SUMMARY} bytes"),
        });
    }
    if summary.contains('\n') || summary.contains('\r') {
        return Err(Refusal::BadSummary {
            summary: summary.to_owned(),
            reason: String::from("it contains a newline"),
        });
    }
    let first = summary.chars().next().unwrap_or('\0');
    if !first.is_ascii_lowercase() {
        return Err(Refusal::BadSummary {
            summary: summary.to_owned(),
            reason: String::from("it does not start with a lowercase letter"),
        });
    }
    if summary.ends_with('.') {
        return Err(Refusal::BadSummary {
            summary: summary.to_owned(),
            reason: String::from("it ends with a period"),
        });
    }
    Ok(())
}

/// Validate a text edit's path, before and after.
/// The `[permissions]` table of a skill manifest, or `None` when it has none.
///
/// The section runs from the `[permissions]` header to the next table header.
/// Comments after the header are allowed, as TOML allows them; `[permissions.x]`
/// is a different table and is not this one. `None` and `Some("")` are different
/// values, so removing an empty table is a change too. The comparison is byte
/// equality of the section, which is why a reformat inside it is refused: the
/// rule is "the declared reach does not change", and a rule that tried to
/// normalise TOML by hand would be a second parser.
fn permissions_section(text: &str) -> Option<&str> {
    const HEADER: &str = "[permissions]";
    let mut offset = 0;
    let mut start = None;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_start();
        if let Some(started) = start {
            if trimmed.starts_with('[') {
                return Some(&text[started..offset]);
            }
        } else if let Some(rest) = trimmed.strip_prefix(HEADER)
            && (rest.trim().is_empty() || rest.trim_start().starts_with('#'))
        {
            start = Some(offset);
        }
        offset += line.len();
    }
    start.map(|started| &text[started..])
}

fn validate_edit(path: &str, before: &str, after: &str) -> Result<(), Refusal> {
    if after.trim().is_empty() {
        return Err(Refusal::EmptyAfter {
            path: path.to_owned(),
        });
    }
    if before == after {
        return Err(Refusal::Unchanged {
            path: path.to_owned(),
        });
    }
    Ok(())
}
