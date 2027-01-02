//! The refusals a vault read produces.
//!
//! Three properties are non-negotiable here, because a note is a human's file
//! and a parser is a guest in it (ADR-0006):
//!
//! 1. **A malformed note names the file, the line, and what was expected.**
//!    "invalid frontmatter" sends the reader to read their own note from the
//!    top; `public/a.md:12: expected a closing `---` line, found the end of the
//!    file` sends them to line 12. Every [`NoteDefect`] renders as exactly
//!    that shape, and [`VaultError::Note`] prepends the path.
//! 2. **A missing vault names `replen init`.** A directory that is not there is
//!    not an internal failure, it is a workspace that was never created, and
//!    the sentence says which command creates it.
//! 3. **The codes come from the closed set** in `docs/errors.md`. A malformed
//!    note is `schema.invalid`, an unusable note path is `path.invalid`, and a
//!    vault that is not there is `path.not_found`. No code is invented here: a
//!    code that exists only in a `match` arm is a defect, so this module
//!    borrows rather than adds.

use core::fmt;
use std::path::PathBuf;

/// The code a malformed note carries.
pub const CODE_INVALID: &str = "schema.invalid";

/// The code an unusable note path carries.
pub const CODE_PATH: &str = "path.invalid";

/// The code a vault that is not there carries.
pub const CODE_MISSING: &str = "path.not_found";

/// Why a note's bytes are not a note the parser can read.
///
/// Every variant is a fact about a position in the file, so every variant
/// carries a line number. The message has one shape - `line N: expected X,
/// found Y` - so a reader learns it once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoteDefect {
    /// The frontmatter opens with `---` and never closes.
    UnterminatedFrontmatter {
        /// The line the opening `---` is on.
        line: usize,
    },
    /// A frontmatter line is not a `key: value` pair, a list item, a comment,
    /// or a blank line.
    FrontmatterLine {
        /// The line.
        line: usize,
        /// The line's text, trimmed of its terminator.
        found: String,
    },
    /// One frontmatter key is declared twice, so the note says two things.
    DuplicateKey {
        /// The second declaration.
        line: usize,
        /// The key, as written.
        key: String,
        /// The first declaration.
        first: usize,
    },
    /// A block id marker with nothing after it.
    EmptyBlockId {
        /// The line.
        line: usize,
    },
    /// The bytes are not UTF-8.
    NotUtf8 {
        /// The line the first invalid byte falls on.
        line: usize,
        /// The byte offset of the first invalid byte.
        offset: usize,
    },
}

impl NoteDefect {
    /// The line the defect is on, 1-based.
    #[must_use]
    pub const fn line(&self) -> usize {
        match self {
            Self::UnterminatedFrontmatter { line }
            | Self::FrontmatterLine { line, .. }
            | Self::DuplicateKey { line, .. }
            | Self::EmptyBlockId { line }
            | Self::NotUtf8 { line, .. } => *line,
        }
    }

    /// What the note should have had there, as a noun phrase.
    #[must_use]
    pub fn expected(&self) -> String {
        match self {
            Self::UnterminatedFrontmatter { .. } => String::from("a closing `---` line"),
            Self::FrontmatterLine { .. } => {
                String::from("`key: value`, a `- ` list item, or a `#` comment")
            }
            Self::DuplicateKey { first, .. } => {
                format!("a key not already declared on line {first}")
            }
            Self::EmptyBlockId { .. } => String::from("a block id after `^`"),
            Self::NotUtf8 { .. } => String::from("UTF-8 text"),
        }
    }

    /// What the note has there instead.
    #[must_use]
    pub fn found(&self) -> String {
        match self {
            Self::UnterminatedFrontmatter { .. } => String::from("the end of the file"),
            Self::FrontmatterLine { found, .. } => format!("`{}`", found.trim_end()),
            Self::DuplicateKey { key, .. } => format!("`{key}` again"),
            Self::EmptyBlockId { .. } => String::from("nothing"),
            Self::NotUtf8 { offset, .. } => format!("an invalid byte at offset {offset}"),
        }
    }
}

/// The defect a byte string that is not UTF-8 reports.
///
/// The line is the line the first invalid byte falls on, counted from one, and
/// the offset is the byte offset the UTF-8 decoder named. Both readers that
/// turn a [`std::string::FromUtf8Error`] into a defect go through here, so the
/// two numbers cannot be computed differently.
pub(crate) fn not_utf8(error: &std::string::FromUtf8Error) -> NoteDefect {
    let offset = error.utf8_error().valid_up_to();
    let newlines = error.as_bytes()[..offset]
        .iter()
        .fold(0, |count, byte| count + usize::from(*byte == b'\n'));
    NoteDefect::NotUtf8 {
        line: newlines + 1,
        offset,
    }
}

impl fmt::Display for NoteDefect {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "line {}: expected {}, found {}",
            self.line(),
            self.expected(),
            self.found()
        )
    }
}

impl std::error::Error for NoteDefect {}

/// Why a note path cannot be used.
///
/// Most variants are facts about the string, which is what [`crate::replen_vault::NotePath`]
/// parses. [`PathDefect::Hardlinked`] and [`PathDefect::EscapesVault`] are
/// facts about the file the string names, and they exist here because a path
/// is refused the same way whether the string or the file is the reason.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathDefect {
    /// The path is empty.
    Empty,
    /// The path starts with `/`.
    Absolute,
    /// The path uses a backslash, which is a separator on another platform and
    /// a legal filename character here.
    Backslash,
    /// The path does not end in `.md`.
    NotMarkdown,
    /// The path has a component that is empty (`a//b`).
    EmptyComponent,
    /// The path has a `.` component.
    Current,
    /// The path has a `..` component, which would leave the vault.
    Parent,
    /// The path is a valid note path, but resolution leaves the vault.
    ///
    /// Every symlink in the path is followed before the containment check, so
    /// a note path that is (or contains) a link whose target is outside the
    /// vault is refused rather than opened. The string is a valid note path;
    /// the resolved target is the reason it cannot be used.
    EscapesVault,
    /// The path is a regular file that another directory entry names.
    ///
    /// A hardlink is a second name for one inode, and the resolved path of the
    /// name the caller used is that name. A rule therefore decides one name
    /// while a read, a write or an edit reaches bytes the other name may be
    /// denied under. The string is a valid note path; the inode is the reason
    /// its bytes cannot be read or written.
    Hardlinked {
        /// How many directory entries name the inode.
        links: u64,
    },
}

impl fmt::Display for PathDefect {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            Self::Empty => "the path is empty",
            Self::Absolute => "the path is absolute; a note path is vault-relative",
            Self::Backslash => "the path contains a backslash; use `/` as the separator",
            Self::NotMarkdown => "the path does not end in `.md`",
            Self::EmptyComponent => "the path has an empty component (`a//b`)",
            Self::Current => "the path has a `.` component",
            Self::Parent => "the path has a `..` component, which would leave the vault",
            Self::EscapesVault => {
                "the path resolves outside the vault, after its symlinks were followed"
            }
            Self::Hardlinked { links } => {
                return write!(
                    formatter,
                    "the file has {links} names (a hardlink is a second name for the same bytes); \
                     a rule matches one name and cannot see the others, so remove the extra link \
                     or use a single-named copy"
                );
            }
        };
        formatter.write_str(text)
    }
}

impl std::error::Error for PathDefect {}

/// Why a vault could not be opened, walked or read.
#[derive(Debug)]
pub enum VaultError {
    /// There is no vault at the path a workspace names.
    Missing {
        /// Where the vault should be.
        path: PathBuf,
    },
    /// Something is there and it is not a directory.
    NotDirectory {
        /// What is there.
        path: PathBuf,
    },
    /// A note or a directory could not be read.
    Read {
        /// The path.
        path: PathBuf,
        /// The operating system's reason.
        source: std::io::Error,
    },
    /// A note's bytes are not a note.
    Note {
        /// The note, vault-relative.
        path: String,
        /// What is wrong and where.
        defect: NoteDefect,
    },
    /// A note path cannot be used: the string is malformed, or the file it
    /// names is refused.
    NotePath {
        /// The path, as written.
        path: String,
        /// Why it cannot be used.
        reason: PathDefect,
    },
    /// A directory could not be created or listed.
    Layout {
        /// The path.
        path: PathBuf,
        /// The operating system's reason.
        source: std::io::Error,
    },
    /// A note claims something about a symbol outside this workspace.
    ///
    /// ADR-0010 decision 3: the vault documents this repository, the index
    /// documents the world. A note may point at a dependency ("we wrap nix's
    /// signal API, see `process.rs`") and may never restate its surface,
    /// because there is nothing in this repository to hash such a claim
    /// against and it would go stale silently.
    ThirdPartySymbol {
        /// The note, vault-relative.
        note: String,
        /// The line the claim is declared on.
        line: usize,
        /// The claim as written.
        target: String,
        /// The name it starts with, which no project of this workspace answers
        /// to.
        root: String,
    },
}

impl VaultError {
    /// The code this refusal carries, from `docs/errors.md`.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Missing { .. } | Self::NotDirectory { .. } => CODE_MISSING,
            Self::Read { .. }
            | Self::Layout { .. }
            | Self::Note { .. }
            | Self::ThirdPartySymbol { .. } => CODE_INVALID,
            Self::NotePath { .. } => CODE_PATH,
        }
    }
}

impl fmt::Display for VaultError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing { path } => write!(
                formatter,
                "no vault at {}; run `replen init` to create one",
                path.display()
            ),
            Self::NotDirectory { path } => write!(
                formatter,
                "{} is not a directory; run `replen init` to create the vault layout",
                path.display()
            ),
            Self::Read { path, source } => {
                write!(formatter, "cannot read {}: {source}", path.display())
            }
            Self::Note { path, defect } => write!(formatter, "{path}:{defect}"),
            Self::NotePath { path, reason } => write!(formatter, "`{path}`: {reason}"),
            Self::Layout { path, source } => {
                write!(
                    formatter,
                    "cannot create or list {}: {source}",
                    path.display()
                )
            }
            Self::ThirdPartySymbol {
                note,
                line,
                target,
                root,
            } => write!(
                formatter,
                "{note}:{line}: `{target}` names `{root}`, which is not a project of this \
                 workspace; a note may point at a dependency and may never restate its \
                 surface (ADR-0010)"
            ),
        }
    }
}

impl std::error::Error for VaultError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Read { source, .. } | Self::Layout { source, .. } => Some(source),
            Self::Note { defect, .. } => Some(defect),
            Self::Missing { .. }
            | Self::NotDirectory { .. }
            | Self::NotePath { .. }
            | Self::ThirdPartySymbol { .. } => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_core::WORKSPACE_MARKER;

    #[test]
    fn a_defect_renders_the_line_the_expectation_and_the_fact() {
        let defect = NoteDefect::UnterminatedFrontmatter { line: 1 };
        assert_eq!(
            defect.to_string(),
            "line 1: expected a closing `---` line, found the end of the file"
        );
    }

    #[test]
    fn a_frontmatter_line_names_what_was_there() {
        let defect = NoteDefect::FrontmatterLine {
            line: 4,
            found: String::from("not a pair  "),
        };
        assert_eq!(
            defect.to_string(),
            "line 4: expected `key: value`, a `- ` list item, or a `#` comment, found `not a pair`"
        );
    }

    #[test]
    fn a_duplicate_key_points_at_the_first_declaration() {
        let defect = NoteDefect::DuplicateKey {
            line: 5,
            key: String::from("status"),
            first: 2,
        };
        assert_eq!(
            defect.to_string(),
            "line 5: expected a key not already declared on line 2, found `status` again"
        );
    }

    #[test]
    fn a_malformed_note_is_prefixed_with_the_file() {
        let error = VaultError::Note {
            path: String::from("public/a.md"),
            defect: NoteDefect::EmptyBlockId { line: 7 },
        };
        assert_eq!(
            error.to_string(),
            "public/a.md:line 7: expected a block id after `^`, found nothing"
        );
        assert_eq!(error.code(), CODE_INVALID);
    }

    #[test]
    fn a_missing_vault_names_the_command_that_creates_it() {
        let error = VaultError::Missing {
            path: PathBuf::from(format!("/w/{WORKSPACE_MARKER}/vault")),
        };
        let message = error.to_string();
        assert!(message.contains("replen init"), "{message}");
        assert_eq!(error.code(), CODE_MISSING);
    }

    #[test]
    fn every_path_defect_has_its_own_sentence() {
        let defects = [
            PathDefect::Empty,
            PathDefect::Absolute,
            PathDefect::Backslash,
            PathDefect::NotMarkdown,
            PathDefect::EmptyComponent,
            PathDefect::Current,
            PathDefect::Parent,
            PathDefect::EscapesVault,
            PathDefect::Hardlinked { links: 2 },
        ];
        let mut seen: Vec<String> = Vec::new();
        for defect in defects {
            let text = defect.to_string();
            assert_ne!(text, "");
            assert!(
                !seen.contains(&text),
                "two defects share a sentence: {text}"
            );
            seen.push(text);
        }
    }
}
