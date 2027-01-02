//! The typed refusals the skill catalog produces.
//!
//! Every variant maps to `schema.invalid` in the closed set of
//! `docs/errors.md`, and every variant that comes from a declaration names the
//! file it came from and the key it is about. "Invalid" alone teaches nothing
//! and gets retried: the operator needs to know which `SKILL.toml`, and which
//! line of it, to change.
//!
//! The key is the path through the document, spelled the way the author sees
//! it: `skill.name`, `python.pure`, `tools.triage.entry`, `mcp[1].transport`,
//! `permissions.filesystem`. A key that appears in a message but not in the
//! document is a bug, so the key is built from the same string the reader
//! matched on.
//!
//! Nothing here is a warning. A skill whose declaration is ambiguous is a skill
//! whose instructions would be loaded with a permission nobody meant to grant,
//! and the only cheap moment to refuse is the moment it is read.

use core::fmt;
use std::path::PathBuf;

use crate::replen_skills::schema::Layer;

/// The code a skill refusal carries, from `docs/errors.md`.
pub const CODE: &str = "schema.invalid";

/// The key a dependency refusal is about, spelled once.
pub const DEPENDENCIES_KEY: &str = "skill.dependencies";

/// Why a `SKILL.toml`, or a catalog built from several of them, was refused.
#[derive(Debug)]
pub enum SkillError {
    /// A file or a directory could not be read.
    Read {
        /// The path.
        path: PathBuf,
        /// The operating system's reason.
        source: std::io::Error,
    },
    /// A file is not valid TOML.
    Syntax {
        /// The file.
        path: PathBuf,
        /// The parser's message, which carries its own line and column.
        message: String,
    },
    /// A declaration is valid TOML but violates one rule.
    ///
    /// One variant covers every key-level rule because the shape of the
    /// refusal is the same in every case: the file, the key, and one clause
    /// saying what to change.
    Invalid {
        /// The file.
        path: PathBuf,
        /// The key, as the author spells it in the document.
        key: String,
        /// What is wrong, in one clause.
        reason: String,
    },
    /// A directory under a skills root carries no `SKILL.toml`.
    MissingManifest {
        /// The manifest that was looked for.
        path: PathBuf,
        /// The `SKILL.md` sitting there instead, when there is one.
        ///
        /// It is reported so the absence of a Markdown path is visible rather
        /// than silent: an author who ships only a `SKILL.md` gets a refusal
        /// that names the format, not an empty catalog (ADR-0004).
        markdown: Option<PathBuf>,
    },
    /// Two layers declare one skill name and neither says which wins.
    Conflict {
        /// The name both layers declare.
        name: String,
        /// The layer that wins by precedence.
        higher: Layer,
        /// The declaration in the higher layer.
        higher_path: PathBuf,
        /// The layer that loses by precedence.
        lower: Layer,
        /// The declaration in the lower layer.
        lower_path: PathBuf,
    },
    /// A skill depends on a skill the catalog does not install.
    ///
    /// It is its own variant because the catalog, not the file, is what knows:
    /// the declaration is well formed and the *set* is not. Its key is still
    /// `skill.dependencies`, because the operator's edit is in that file.
    MissingDependency {
        /// The file that declared the dependency.
        path: PathBuf,
        /// The skill that declared it.
        skill: String,
        /// The dependency that no layer installs.
        dependency: String,
    },
}

impl SkillError {
    /// The stable, machine-readable code.
    ///
    /// The model branches on this and never on [`Display`](fmt::Display).
    #[must_use]
    pub const fn code(&self) -> &'static str {
        CODE
    }

    /// The error class, as `docs/errors.md` defines it.
    ///
    /// A skill that is malformed cannot start working by being read twice, so
    /// every variant is terminal.
    #[must_use]
    pub const fn class(&self) -> &'static str {
        "terminal"
    }

    /// The file the refusal came from, when it came from one.
    ///
    /// A catalog-level refusal - two layers disagreeing about one name - has no
    /// single file, so it answers `None` and names both paths in its
    /// [`Display`](fmt::Display).
    #[must_use]
    pub fn path(&self) -> Option<&std::path::Path> {
        match self {
            Self::Read { path, .. }
            | Self::Syntax { path, .. }
            | Self::Invalid { path, .. }
            | Self::MissingManifest { path, .. }
            | Self::MissingDependency { path, .. } => Some(path),
            Self::Conflict { .. } => None,
        }
    }

    /// The key the refusal is about, when it is about one.
    ///
    /// Only a refusal that comes from a declaration carries a key: a syntax
    /// error is refused by the parser before any key is known, and a missing
    /// manifest has no key to name. Callers that render a table of findings use
    /// this to put the refusal in the right column.
    #[must_use]
    pub fn key(&self) -> Option<&str> {
        match self {
            Self::Invalid { key, .. } => Some(key),
            Self::MissingDependency { .. } => Some(DEPENDENCIES_KEY),
            _ => None,
        }
    }
}

impl fmt::Display for SkillError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read { path, source } => {
                write!(f, "cannot read {}: {source}", path.display())
            }
            Self::Syntax { path, message } => write!(f, "{}: {message}", path.display()),
            Self::Invalid { path, key, reason } => {
                write!(f, "{}: `{key}`: {reason}", path.display())
            }
            Self::MissingManifest { path, markdown } => {
                write!(
                    f,
                    "{}: no skill manifest here; a skill declares itself in {}",
                    path.display(),
                    crate::replen_skills::manifest::MANIFEST
                )?;
                if let Some(markdown) = markdown {
                    write!(
                        f,
                        ", and {} is not read: the Markdown view is rendered on the wire from \
                         the TOML and never stored (ADR-0004)",
                        markdown.display()
                    )?;
                }
                Ok(())
            }
            Self::Conflict {
                name,
                higher,
                higher_path,
                lower,
                lower_path,
            } => write!(
                f,
                "skill `{name}` is declared twice, in {} ({}) and in {} ({}): the {} declaration \
                 must set `override = true` to shadow the {} one, because otherwise nothing \
                 decides which is installed",
                higher_path.display(),
                higher.as_str(),
                lower_path.display(),
                lower.as_str(),
                higher.as_str(),
                lower.as_str(),
            ),
            Self::MissingDependency {
                path,
                skill,
                dependency,
            } => write!(
                f,
                "{}: `{DEPENDENCIES_KEY}`: skill `{skill}` depends on `{dependency}`, which no \
                 layer installs",
                path.display()
            ),
        }
    }
}

impl std::error::Error for SkillError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Read { source, .. } => Some(source),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_core::WORKSPACE_MARKER;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn an_invalid_key_names_its_file_and_its_key() -> TestResult {
        let error = SkillError::Invalid {
            path: PathBuf::from(format!("/w/{WORKSPACE_MARKER}/skills/x/SKILL.toml")),
            key: "skill.name".to_owned(),
            reason: "it is empty".to_owned(),
        };
        let rendered = error.to_string();
        assert!(
            rendered.contains(&format!("/w/{WORKSPACE_MARKER}/skills/x/SKILL.toml")),
            "{rendered}"
        );
        assert!(rendered.contains("`skill.name`"), "{rendered}");
        assert_eq!(error.key(), Some("skill.name"));
        assert_eq!(error.code(), "schema.invalid");
        assert_eq!(error.class(), "terminal");
        Ok(())
    }

    #[test]
    fn a_conflict_names_both_declarations() -> TestResult {
        let error = SkillError::Conflict {
            name: "triage".to_owned(),
            higher: Layer::Project,
            higher_path: PathBuf::from(format!("/w/{WORKSPACE_MARKER}/skills/triage/SKILL.toml")),
            lower: Layer::Global,
            lower_path: PathBuf::from("/h/.config/replen/skills/triage/SKILL.toml"),
        };
        let rendered = error.to_string();
        assert!(
            rendered.contains(&format!("/w/{WORKSPACE_MARKER}/skills/triage/SKILL.toml")),
            "{rendered}"
        );
        assert!(
            rendered.contains("/h/.config/replen/skills/triage/SKILL.toml"),
            "{rendered}"
        );
        assert!(rendered.contains("override = true"), "{rendered}");
        Ok(())
    }

    #[test]
    fn a_missing_manifest_names_the_format_it_wanted() -> TestResult {
        let error = SkillError::MissingManifest {
            path: PathBuf::from(format!("/w/{WORKSPACE_MARKER}/skills/x/SKILL.toml")),
            markdown: Some(PathBuf::from(format!(
                "/w/{WORKSPACE_MARKER}/skills/x/SKILL.md"
            ))),
        };
        let rendered = error.to_string();
        assert!(rendered.contains("SKILL.toml"), "{rendered}");
        assert!(rendered.contains("SKILL.md"), "{rendered}");
        assert!(rendered.contains("ADR-0004"), "{rendered}");
        Ok(())
    }
}
