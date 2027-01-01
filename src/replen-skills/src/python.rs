//! The namespace a skill's tools are called under, and the names it may not take.
//!
//! A skill's tools are named `skillname.tool` (S5.2). The skill half is the
//! declared name exactly as it appears in `SKILL.toml`, hyphens included:
//! `build-log-triage.triage`. It is *not* rewritten to a Python identifier,
//! because `build_log_triage.triage` would be a name the declaration does not
//! contain, and a silent rename is how two skills become one. The proxy that
//! resolves the string is R2.11; this module only declares the name and refuses
//! a collision before any code is installed.
//!
//! # What is reserved
//!
//! Every cell namespace already binds `ai`, `bash`, `audit` and `ui`
//! (`python/replen_runtime/namespace.py`, `RUNTIME_NAMES`). `ai` is the whole
//! capability surface and `bash`, `audit` and `ui` are handles on live state,
//! so a skill with one of those names would shadow the runtime's own binding. The daemon
//! supplies the native capability namespaces it assembled (`fs`, `git`,
//! `knowledge`, ...) through [`ReservedNamespaces::with_native`]: the list is
//! handed in rather than copied, because a second copy of the bridge's table
//! would be a list that drifts.
//!
//! A collision is refused, never renamed. See [`crate::replen_skills::overlay`] for the install
//! path that turns the refusal into a notice.

use std::collections::BTreeSet;
use std::fmt;

use crate::replen_skills::schema::{SkillName, SkillNameError, is_identifier};

/// The names every cell namespace already holds.
///
/// These are `RUNTIME_NAMES` in `python/replen_runtime/namespace.py`, not a second
/// invention: the runtime binds them before a cell runs, so a skill that took
/// one would shadow a name the model is told to expect.
pub const RUNTIME_NAMESPACES: [&str; 10] = [
    "ai",
    "replen",
    "audit",
    "ui",
    "show",
    "Target",
    "ContextOptions",
    "Diff",
    "Table",
    "Tree",
];

/// Why a skill may not take a namespace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NamespaceError {
    /// The name is the runtime's or a native capability namespace's.
    Reserved {
        /// The name the skill asked for.
        name: String,
    },
}

impl fmt::Display for NamespaceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Reserved { name } => write!(
                f,
                "`{name}` is reserved by the runtime or a native capability namespace; a skill \
                 may not take it as its namespace"
            ),
        }
    }
}

impl std::error::Error for NamespaceError {}

/// The namespace names a skill may not take.
///
/// [`ReservedNamespaces::new`] holds the runtime names. A caller adds the
/// native namespaces it assembled with [`ReservedNamespaces::with_native`], so
/// the bridge's table remains the one source of truth for those names.
#[derive(Debug, Clone)]
pub struct ReservedNamespaces {
    reserved: BTreeSet<String>,
}

impl ReservedNamespaces {
    /// The runtime names, and nothing else.
    #[must_use]
    pub fn new() -> Self {
        let mut reserved = BTreeSet::new();
        for name in RUNTIME_NAMESPACES {
            reserved.insert(name.to_owned());
        }
        Self { reserved }
    }

    /// Add one native capability namespace.
    ///
    /// This is the daemon's list (`fs`, `git`, `knowledge`, ...), not a fixed
    /// table here: a namespace the bridge declares after this crate was written
    /// is still refused when the daemon passes it.
    #[must_use]
    pub fn with_native(mut self, name: impl Into<String>) -> Self {
        self.reserved.insert(name.into());
        self
    }

    /// Whether `name` is reserved.
    #[must_use]
    pub fn contains(&self, name: &str) -> bool {
        self.reserved.contains(name)
    }

    /// Refuse `skill` if its name is reserved.
    ///
    /// # Errors
    ///
    /// Returns [`NamespaceError::Reserved`] naming the skill when the name is
    /// one of the runtime's or a native namespace's.
    pub fn refuse(&self, skill: &SkillName) -> Result<(), NamespaceError> {
        if self.contains(skill.as_str()) {
            return Err(NamespaceError::Reserved {
                name: skill.to_string(),
            });
        }
        Ok(())
    }
}

impl Default for ReservedNamespaces {
    fn default() -> Self {
        Self::new()
    }
}

/// Why a text is not a `skillname.tool` name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolNameError {
    /// The text does not contain exactly the one dot that separates the halves.
    Shape {
        /// The text that was refused.
        text: String,
    },
    /// The skill half is not a valid skill name.
    Skill {
        /// The skill half that was refused.
        text: String,
        /// Why it is not a skill name.
        reason: SkillNameError,
    },
    /// The tool half is not a Python identifier.
    Tool {
        /// The tool half that was refused.
        name: String,
    },
}

impl fmt::Display for ToolNameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Shape { text } => write!(
                f,
                "`{text}` is not a skill tool name; a tool is `skillname.tool`"
            ),
            Self::Skill { text, reason } => {
                write!(f, "`{text}` does not name a skill: {reason}")
            }
            Self::Tool { name } => write!(
                f,
                "`{name}` is not a Python identifier; a tool name is a Python identifier"
            ),
        }
    }
}

impl std::error::Error for ToolNameError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Skill { reason, .. } => Some(reason),
            Self::Shape { .. } | Self::Tool { .. } => None,
        }
    }
}

/// One callable tool, named `skillname.tool`.
///
/// The name is a string, not a Python attribute path, because a skill name may
/// contain a hyphen. The proxy (R2.11) resolves this string; nothing here
/// dispatches a call.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ToolName {
    skill: SkillName,
    tool: String,
}

impl ToolName {
    /// Name one tool of one skill.
    ///
    /// # Errors
    ///
    /// Returns [`ToolNameError::Tool`] when `tool` is not a Python identifier.
    /// The skill name was already validated by [`SkillName::parse`].
    pub fn new(skill: &SkillName, tool: &str) -> Result<Self, ToolNameError> {
        if !is_identifier(tool) {
            return Err(ToolNameError::Tool {
                name: tool.to_owned(),
            });
        }
        Ok(Self {
            skill: skill.clone(),
            tool: tool.to_owned(),
        })
    }

    /// Read a `skillname.tool` string.
    ///
    /// # Errors
    ///
    /// Returns [`ToolNameError::Shape`] when there is no separating dot,
    /// [`ToolNameError::Skill`] when the skill half is not a skill name, and
    /// [`ToolNameError::Tool`] when the tool half is not an identifier.
    pub fn parse(text: &str) -> Result<Self, ToolNameError> {
        let Some((skill, tool)) = text.split_once('.') else {
            return Err(ToolNameError::Shape {
                text: text.to_owned(),
            });
        };
        let skill = SkillName::parse(skill).map_err(|reason| ToolNameError::Skill {
            text: skill.to_owned(),
            reason,
        })?;
        Self::new(&skill, tool)
    }

    /// The skill half.
    #[must_use]
    pub const fn skill(&self) -> &SkillName {
        &self.skill
    }

    /// The tool half, the key of its `[tools.<name>]` table.
    #[must_use]
    pub fn tool(&self) -> &str {
        &self.tool
    }
}

impl fmt::Display for ToolName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.skill, self.tool)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn tool_namespace_is_the_skill_and_the_tool_exactly() -> TestResult {
        let skill = SkillName::parse("build-log-triage")?;
        let name = ToolName::new(&skill, "triage")?;

        // Hyphens are kept. Mapping them to underscores would make the name
        // disagree with the declaration, and two skills could then land on one
        // namespace without a refusal.
        assert_eq!(name.to_string(), "build-log-triage.triage");
        assert_eq!(name.skill().as_str(), "build-log-triage");
        assert_eq!(name.tool(), "triage");

        let parsed = ToolName::parse("build-log-triage.triage")?;
        assert_eq!(parsed, name);
        Ok(())
    }

    #[test]
    fn tool_namespace_refuses_the_runtime_names() -> TestResult {
        let reserved = ReservedNamespaces::new();
        for name in RUNTIME_NAMESPACES {
            // Runtime bindings such as `Target` start with a capital letter and
            // can never be a skill name; the lowercase ones are the collision.
            let Ok(skill) = SkillName::parse(name) else {
                assert!(
                    name.starts_with(|c: char| c.is_ascii_uppercase()),
                    "a runtime name outside the skill-name grammar must be capitalised: {name}"
                );
                continue;
            };
            let error = reserved
                .refuse(&skill)
                .err()
                .ok_or_else(|| format!("`{name}` must be refused"))?;
            assert!(error.to_string().contains(name), "{error}");
            assert!(error.to_string().contains("reserved"), "{error}");
        }

        let allowed = SkillName::parse("triage")?;
        assert_eq!(reserved.refuse(&allowed), Ok(()));
        Ok(())
    }

    #[test]
    fn tool_namespace_matches_the_python_runtime_names() -> TestResult {
        // Two languages, one list. The Python runtime binds `RUNTIME_NAMES`
        // before a cell runs, and this crate refuses a skill that takes one of
        // them; changing one side and not the other is how `audit` became
        // shadowable. The test reads the Python tuple rather than restating it,
        // so there is no third list to drift.
        let path = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-skills"))
            .join("../../python/replen_runtime/namespace.py");
        let source = std::fs::read_to_string(&path)
            .map_err(|error| format!("read {}: {error}", path.display()))?;
        let marker = "RUNTIME_NAMES = (";
        let start = source
            .find(marker)
            .ok_or("RUNTIME_NAMES is not in the runtime namespace")?;
        let open = start + marker.len();
        let close = source[open..]
            .find(')')
            .ok_or("RUNTIME_NAMES has no closing parenthesis")?;
        let names: Vec<&str> = source[open..open + close]
            .split(',')
            .map(str::trim)
            .map(|name| name.trim_matches(|c| c == '"' || c == '\''))
            .filter(|name| !name.is_empty())
            .collect();

        assert_eq!(
            names,
            RUNTIME_NAMESPACES.to_vec(),
            "the Rust reservation list and python/replen_runtime/namespace.py disagree"
        );
        Ok(())
    }

    #[test]
    fn tool_namespace_refuses_a_native_namespace() -> TestResult {
        let reserved = ReservedNamespaces::new()
            .with_native("fs")
            .with_native("git");
        assert!(reserved.contains("fs"));
        assert!(reserved.contains("git"));
        assert!(!reserved.contains("fss"));

        let skill = SkillName::parse("fs")?;
        let error = reserved
            .refuse(&skill)
            .err()
            .ok_or("a native namespace must be refused")?;
        assert!(error.to_string().contains("fs"), "{error}");

        // Exact comparison: `fss` is not `fs`, so the refusal is not a prefix
        // match that would take a legitimate name with it.
        assert_eq!(reserved.refuse(&SkillName::parse("fss")?), Ok(()));
        Ok(())
    }

    #[test]
    fn tool_namespace_refuses_a_malformed_tool_name() -> TestResult {
        let skill = SkillName::parse("triage")?;
        assert!(matches!(
            ToolName::new(&skill, "triage-me"),
            Err(ToolNameError::Tool { .. })
        ));
        assert!(matches!(
            ToolName::new(&skill, ""),
            Err(ToolNameError::Tool { .. })
        ));
        assert!(matches!(
            ToolName::parse("triage"),
            Err(ToolNameError::Shape { .. })
        ));
        assert!(matches!(
            ToolName::parse("triage:run"),
            Err(ToolNameError::Shape { .. })
        ));
        assert!(matches!(
            ToolName::parse("Triage.run"),
            Err(ToolNameError::Skill { .. })
        ));
        Ok(())
    }

    #[test]
    fn tool_namespace_refuses_a_second_dot() -> TestResult {
        // A tool name is an identifier and cannot contain a dot. Both halves
        // are checked, so the second dot is refused rather than folded into a
        // generated module name.
        let error = ToolName::parse("triage.run.me")
            .err()
            .ok_or("a second dot must not be accepted")?;
        assert!(matches!(error, ToolNameError::Tool { .. }), "{error}");
        assert!(error.to_string().contains("run.me"), "{error}");
        Ok(())
    }
}
