//! One imported instruction document, its sections and its hash.
//!
//! # What an instruction is
//!
//! An instruction is not prose a model is asked to obey. It is a node: a
//! document, parsed on index into sections, each of which carries
//!
//! - an [`InstructionId`] - `<document>#<heading-slug>` - that another
//!   instruction can name;
//! - its [`Origin`] (the harness's own system text, `AGENTS.md`, `CLAUDE.md`, or
//!   a vault note);
//! - its [`Scope`] (project, workspace or global);
//! - its [`Priority`], which is derived from the two above and from nothing
//!   else;
//! - a content hash of the section's own text, so a prompt can say which bytes
//!   it ran under.
//!
//! # Sections, not files
//!
//! A vault note that supersedes one section of `AGENTS.md` must not delete the
//! rest of it, so the unit of identity is the section: a `## heading` starts
//! one, and the text before the first heading is the `preamble` section. The
//! heading is part of the section's rendered lines, because a section lifted
//! out of its document is still readable.
//!
//! # `supersedes` is declared, never inferred
//!
//! A vault note declares `supersedes: <instruction-id>`, one or more ids
//! separated by commas. Only a [`Origin::VaultNote`] may declare it: an
//! `AGENTS.md` that named a vault note would be an imported file reaching back
//! into the store that is meant to override it. The declaration is parsed here
//! and *applied* in [`crate::replen_instructions::precedence`], which is the only place that decides
//! whether an exclusion happens and records the answer either way.
//!
//! # The hash is FNV-1a, the fingerprint `RoleRecord` already carries
//!
//! It is a fingerprint, not a cryptographic digest: it answers "are these the
//! same bytes", which is what a prompt needs to say, and it does so with a pure
//! function and no dependency. `crates/replen-roles/src/prompt.rs` makes the same
//! choice for a role's prompt, and this crate follows it so that a run record
//! and an import record hash the same way. Editing one word changes the value,
//! which is what makes "the imported hash is visible" a useful statement rather
//! than a constant. [`Document::hash`] covers the whole file, [`Section::hash`]
//! covers the section's rendered lines, and both are sixteen lowercase hex
//! digits.

use std::fmt;

/// Where an instruction came from.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Origin {
    /// The harness's own safety and system text. It outranks everything and
    /// cannot be superseded.
    System,
    /// A project, workspace or global `AGENTS.md`.
    AgentsMd,
    /// A `CLAUDE.md`, which is an `AGENTS.md` equivalent and ranks last.
    ClaudeMd,
    /// A note in the vault that carries instruction prose.
    VaultNote,
}

impl Origin {
    /// The word a report and an id use.
    #[must_use]
    pub const fn tag(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::AgentsMd => "agents-md",
            Self::ClaudeMd => "claude-md",
            Self::VaultNote => "vault-note",
        }
    }

    /// The origin a file name declares, or `None` when it declares none.
    ///
    /// Only the two imported file names are recognised. A vault note is
    /// indexed by the caller that read the vault, which knows the note is one;
    /// guessing from a path would make a file called `AGENTS.md` inside the
    /// vault a project instruction.
    #[must_use]
    pub fn from_path(path: &str) -> Option<Self> {
        let name = path.rsplit('/').next().unwrap_or(path);
        match name {
            "AGENTS.md" => Some(Self::AgentsMd),
            "CLAUDE.md" => Some(Self::ClaudeMd),
            _ => None,
        }
    }
}

impl fmt::Display for Origin {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.tag())
    }
}

/// How far an instruction reaches.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Scope {
    /// The project the work is in.
    Project,
    /// The workspace holding the projects.
    Workspace,
    /// The machine's configuration.
    Global,
}

impl Scope {
    /// The word a report and an id use.
    #[must_use]
    pub const fn tag(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::Workspace => "workspace",
            Self::Global => "global",
        }
    }
}

impl fmt::Display for Scope {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.tag())
    }
}

/// Where an instruction sits in the prompt, highest precedence first.
///
/// The declaration order *is* the order: `Safety` is the lowest variant value
/// and therefore sorts first, and [`Priority::rank`] returns the same number a
/// sort uses. The list is the one `SPEC.md` section 5 states:
///
/// | rank | source |
/// |---|---|
/// | 0 | safety and system |
/// | 1 | project vault instructions |
/// | 2 | project `AGENTS.md` |
/// | 3 | workspace vault |
/// | 4 | global vault |
/// | 5 | global `AGENTS.md` |
/// | 6 | `CLAUDE.md` equivalents |
///
/// Skill instructions are not on this ladder at all: they are additive, they
/// are appended after every imported section, and there is no variant here a
/// caller could use to place one above [`Priority::Safety`].
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Priority {
    /// Safety and system text.
    Safety,
    /// A project's vault instruction.
    ProjectVault,
    /// A project's `AGENTS.md`.
    ProjectAgentsMd,
    /// The workspace's vault instruction.
    WorkspaceVault,
    /// A global vault instruction.
    GlobalVault,
    /// A global `AGENTS.md`.
    GlobalAgentsMd,
    /// A `CLAUDE.md` or its equivalent.
    ClaudeMd,
}

impl Priority {
    /// The rank a sort uses, and the one a report prints.
    #[must_use]
    pub const fn rank(self) -> u8 {
        match self {
            Self::Safety => 0,
            Self::ProjectVault => 1,
            Self::ProjectAgentsMd => 2,
            Self::WorkspaceVault => 3,
            Self::GlobalVault => 4,
            Self::GlobalAgentsMd => 5,
            Self::ClaudeMd => 6,
        }
    }

    /// The priority of one origin at one scope.
    ///
    /// The table is total: every origin at every scope has an answer, and no
    /// answer is a function of the document's text. That is what makes
    /// precedence a property of the import rather than of what a file says
    /// about itself.
    #[must_use]
    pub const fn of(origin: Origin, scope: Scope) -> Self {
        match origin {
            Origin::System => Self::Safety,
            Origin::AgentsMd => match scope {
                Scope::Project => Self::ProjectAgentsMd,
                Scope::Workspace | Scope::Global => Self::GlobalAgentsMd,
            },
            Origin::ClaudeMd => Self::ClaudeMd,
            Origin::VaultNote => match scope {
                Scope::Project => Self::ProjectVault,
                Scope::Workspace => Self::WorkspaceVault,
                Scope::Global => Self::GlobalVault,
            },
        }
    }

    /// The word a report prints.
    #[must_use]
    pub const fn tag(self) -> &'static str {
        match self {
            Self::Safety => "safety",
            Self::ProjectVault => "project-vault",
            Self::ProjectAgentsMd => "project-agents-md",
            Self::WorkspaceVault => "workspace-vault",
            Self::GlobalVault => "global-vault",
            Self::GlobalAgentsMd => "global-agents-md",
            Self::ClaudeMd => "claude-md",
        }
    }
}

impl fmt::Display for Priority {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.tag())
    }
}

/// The identity of one section: `<document>#<heading-slug>`.
///
/// It is the string a vault note writes in `supersedes:`, so it is stable
/// across an index: the document's path and the heading, and nothing derived
/// from the file's position or its row id.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct InstructionId(String);

impl InstructionId {
    /// The identity of a section of `document` under `heading`.
    ///
    /// An empty heading is the document's preamble, whose slug is `preamble`.
    #[must_use]
    pub fn of(document: &str, heading: &str) -> Self {
        Self(format!("{document}#{}", slug(heading)))
    }

    /// Read an identity back, as a `supersedes:` line writes it.
    ///
    /// `None` when the text is empty, carries whitespace, or has no `#`, which
    /// are the three ways a declaration cannot name a section.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        if text.is_empty() || text.split_whitespace().count() != 1 {
            return None;
        }
        let (document, heading) = text.split_once('#')?;
        if document.is_empty() || heading.is_empty() {
            return None;
        }
        Some(Self(text.to_owned()))
    }

    /// The identity as one string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for InstructionId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// A heading, lowercased and hyphenated, so the id survives a re-wording of the
/// capitalisation but not of the words.
fn slug(heading: &str) -> String {
    let mut slug = String::new();
    for character in heading.chars() {
        if character.is_ascii_alphanumeric() {
            slug.push(character.to_ascii_lowercase());
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.is_empty() {
        "preamble".to_owned()
    } else {
        slug
    }
}

/// One section of an imported document.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Section {
    id: InstructionId,
    document: String,
    heading: String,
    origin: Origin,
    scope: Scope,
    priority: Priority,
    hash: String,
    body: Vec<String>,
}

/// The registry label that says a section is an instruction node.
pub const KIND_LABEL: &str = "kind/instruction";

impl Section {
    /// The identity another instruction supersedes.
    #[must_use]
    pub const fn id(&self) -> &InstructionId {
        &self.id
    }

    /// The document it was read from, relative to the root the importer used.
    #[must_use]
    pub fn document(&self) -> &str {
        &self.document
    }

    /// The registry label a graph writes for this node.
    #[must_use]
    pub const fn label(&self) -> &'static str {
        KIND_LABEL
    }

    /// The heading, or the empty string for the preamble.
    #[must_use]
    pub fn heading(&self) -> &str {
        &self.heading
    }

    /// Where it came from.
    #[must_use]
    pub const fn origin(&self) -> Origin {
        self.origin
    }

    /// How far it reaches.
    #[must_use]
    pub const fn scope(&self) -> Scope {
        self.scope
    }

    /// Where it sits in the prompt.
    #[must_use]
    pub const fn priority(&self) -> Priority {
        self.priority
    }

    /// The blake3 of the section's rendered lines, lowercase hex.
    #[must_use]
    pub fn hash(&self) -> &str {
        &self.hash
    }

    /// The lines this section contributes to a prompt.
    ///
    /// The heading is included when there is one, so a section lifted into a
    /// prompt keeps the words that named it.
    #[must_use]
    pub fn lines(&self) -> Vec<String> {
        let mut lines = Vec::with_capacity(self.body.len() + 1);
        if !self.heading.is_empty() {
            lines.push(format!("## {}", self.heading));
        }
        lines.extend(self.body.iter().cloned());
        lines
    }

    /// Whether the section is a safety or system rule.
    ///
    /// This is the one predicate [`crate::replen_instructions::precedence`] consults before it
    /// excludes anything, and it reads the priority rather than the document,
    /// so no file's text can make itself safe.
    #[must_use]
    pub const fn is_safety(&self) -> bool {
        matches!(self.priority, Priority::Safety)
    }
}

/// One imported document: its sections, its hash, and what it supersedes.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Document {
    path: String,
    origin: Origin,
    scope: Scope,
    priority: Priority,
    hash: String,
    sections: Vec<Section>,
    supersedes: Vec<InstructionId>,
}

impl Document {
    /// Parse `text` as a document at `path`.
    ///
    /// Infallible on purpose: an instruction file is not a validated schema,
    /// and a section with no body is a section that contributes no lines rather
    /// than a load failure. What cannot be read is a `supersedes:` line whose
    /// target is not an id; it is ignored, because a declaration that names
    /// nothing cannot exclude anything.
    #[must_use]
    pub fn parse(path: &str, text: &str, origin: Origin, scope: Scope) -> Self {
        let priority = Priority::of(origin, scope);
        let hash = digest(text);
        let mut sections = Vec::new();
        let mut supersedes = Vec::new();

        let mut heading = String::new();
        let mut body: Vec<String> = Vec::new();
        let flush = |sections: &mut Vec<Section>,
                     heading: &str,
                     body: &mut Vec<String>,
                     path: &str,
                     origin: Origin,
                     scope: Scope,
                     priority: Priority| {
            while body.last().is_some_and(|line| line.trim().is_empty()) {
                body.pop();
            }
            let first = body.iter().position(|line| !line.trim().is_empty());
            if heading.is_empty() && first.is_none() {
                body.clear();
                return;
            }
            let text = first.map_or_else(Vec::new, |first| body[first..].to_vec());
            let mut section = Section {
                id: InstructionId::of(path, heading),
                document: path.to_owned(),
                heading: heading.to_owned(),
                origin,
                scope,
                priority,
                hash: String::new(),
                body: text,
            };
            section.hash = digest(&section.lines().join("\n"));
            sections.push(section);
            body.clear();
        };

        for line in text.replace("\r\n", "\n").replace('\r', "\n").lines() {
            let trimmed = line.trim_start();
            if let Some(rest) = trimmed.strip_prefix("supersedes:") {
                if origin == Origin::VaultNote {
                    for target in rest.split(',') {
                        if let Some(id) = InstructionId::parse(target) {
                            supersedes.push(id);
                        }
                    }
                }
                // A declaration line is metadata, never prose: it is not part
                // of the section body it appears in.
                continue;
            }
            if let Some(rest) = line.strip_prefix("## ") {
                flush(
                    &mut sections,
                    &heading,
                    &mut body,
                    path,
                    origin,
                    scope,
                    priority,
                );
                rest.trim().clone_into(&mut heading);
                continue;
            }
            body.push(line.to_owned());
        }
        flush(
            &mut sections,
            &heading,
            &mut body,
            path,
            origin,
            scope,
            priority,
        );

        Self {
            path: path.to_owned(),
            origin,
            scope,
            priority,
            hash,
            sections,
            supersedes,
        }
    }

    /// The path the document was read from.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Where it came from.
    #[must_use]
    pub const fn origin(&self) -> Origin {
        self.origin
    }

    /// How far it reaches.
    #[must_use]
    pub const fn scope(&self) -> Scope {
        self.scope
    }

    /// Where it sits in the prompt.
    #[must_use]
    pub const fn priority(&self) -> Priority {
        self.priority
    }

    /// The blake3 of the whole file, lowercase hex.
    ///
    /// This is the hash a prompt names when it says which imported bytes it
    /// ran under; [`Section::hash`] is the same statement one section down.
    #[must_use]
    pub fn hash(&self) -> &str {
        &self.hash
    }

    /// The sections, in document order.
    #[must_use]
    pub fn sections(&self) -> &[Section] {
        &self.sections
    }

    /// The sections this document declares it supersedes.
    #[must_use]
    pub fn supersedes(&self) -> &[InstructionId] {
        &self.supersedes
    }
}

/// The offset basis of FNV-1a, 64-bit.
const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;

/// The prime of FNV-1a, 64-bit.
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// The FNV-1a fingerprint of `text`, sixteen lowercase hex digits.
///
/// The same function `replen-roles` uses for a prompt, so the two records a run
/// keeps - its prompt and its imported instructions - are hashed one way.
fn digest(text: &str) -> String {
    let mut hash = FNV_OFFSET;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    format!("{hash:016x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_document_splits_into_sections_by_heading() {
        let document = Document::parse(
            "AGENTS.md",
            "# Project\n\nintro\n\n## Build method\n\nrun the gate\n\n## Gates\n\nnone\n",
            Origin::AgentsMd,
            Scope::Project,
        );
        let headings: Vec<&str> = document.sections().iter().map(Section::heading).collect();
        assert_eq!(headings, ["", "Build method", "Gates"]);
        assert_eq!(document.sections()[0].id().as_str(), "AGENTS.md#preamble");
        assert_eq!(document.sections()[0].label(), "kind/instruction");
        assert_eq!(
            document.sections()[1].id().as_str(),
            "AGENTS.md#build-method"
        );
        assert_eq!(
            document.sections()[1].lines(),
            ["## Build method", "run the gate"]
        );
    }

    #[test]
    fn a_heading_keeps_its_words_and_loses_its_punctuation_in_the_id() {
        assert_eq!(
            InstructionId::of("AGENTS.md", "The `gate` is a step!").as_str(),
            "AGENTS.md#the-gate-is-a-step"
        );
        assert!(InstructionId::parse("no-hash").is_none());
        assert!(InstructionId::parse("two words#x").is_none());
        assert!(InstructionId::parse("#x").is_none());
    }

    #[test]
    fn only_a_vault_note_declares_supersedes() {
        let note = Document::parse(
            "inbox/rule.md",
            "supersedes: AGENTS.md#build-method\n\n## Rule\n\nnew text\n",
            Origin::VaultNote,
            Scope::Project,
        );
        assert_eq!(note.supersedes().len(), 1);
        assert_eq!(note.supersedes()[0].as_str(), "AGENTS.md#build-method");
        // The declaration is metadata, not a line of the section it sat in.
        assert!(
            note.sections()
                .iter()
                .flat_map(Section::lines)
                .all(|line| !line.starts_with("supersedes:"))
        );

        let agents = Document::parse(
            "AGENTS.md",
            "supersedes: inbox/rule.md#rule\n\n## Rule\n\nold\n",
            Origin::AgentsMd,
            Scope::Project,
        );
        assert_eq!(agents.supersedes().len(), 0);
    }

    #[test]
    fn a_section_hash_is_the_digest_of_its_lines() {
        let document = Document::parse(
            "AGENTS.md",
            "## Gates\n\nrun the gate\n",
            Origin::AgentsMd,
            Scope::Project,
        );
        let section = &document.sections()[0];
        assert_eq!(
            section.hash(),
            digest(&section.lines().join("\n")),
            "the section hash must be the hash of what it renders"
        );
        assert_eq!(section.hash().len(), 16);
    }
}
