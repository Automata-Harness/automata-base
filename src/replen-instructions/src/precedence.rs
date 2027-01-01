//! The prompt an import renders: precedence, supersession, and the record.
//!
//! # Precedence is a sort, not a negotiation
//!
//! [`assemble`] sorts the sections of an [`Imported`] index by
//! [`Priority::rank`], then by path, then in document order, and emits them.
//! Nothing in the result depends on the order the documents were indexed in, so
//! a watcher that sees two files in either order renders one prompt.
//!
//! # Supersession is explicit and recorded
//!
//! A vault note's `supersedes: <id>` line excludes the section it names. Every
//! declaration produces a [`Supersession`], applied or not, and the
//! [`Assembled`] carries the list. Three outcomes, and the caller can tell them
//! apart:
//!
//! | case | `applied` |
//! |---|---|
//! | the target is an imported, non-safety section | `true` |
//! | the target is safety or system text | `false` |
//! | the target is not in the index | `false` |
//!
//! # No instruction overrides a safety rule
//!
//! [`Section::is_safety`](crate::replen_instructions::instruction::Section::is_safety) is read
//! from the section's [`Priority`], which is
//! derived from its [`Origin`](crate::replen_instructions::Origin), not from its text. A document
//! cannot make itself safety by saying so, and the assembler never excludes a
//! safety section: a `supersedes:` line naming one is recorded as refused and
//! the rule stays in the prompt.
//!
//! # Skill instructions are additive
//!
//! They are appended after every imported section, they have no id, and they
//! cannot be superseded or supersede. That is the type-level form of "additive
//! and never overriding": there is no priority a skill line could carry, so
//! there is nothing to sort it above [`Priority::Safety`].
//!
//! # The hash is visible
//!
//! [`Assembled::sources`] names every document the prompt was built from, with
//! its priority and its blake3 hash, so a run record can say which imported
//! bytes it ran under without keeping the bytes.

use std::collections::BTreeSet;

use crate::replen_instructions::import::Imported;
use crate::replen_instructions::instruction::{InstructionId, Priority};

/// One `supersedes:` declaration and whether it excluded anything.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Supersession {
    target: InstructionId,
    by: String,
    applied: bool,
}

impl Supersession {
    /// The section the declaration named.
    #[must_use]
    pub const fn target(&self) -> &InstructionId {
        &self.target
    }

    /// The document that declared it.
    #[must_use]
    pub fn by(&self) -> &str {
        &self.by
    }

    /// Whether the target was excluded.
    #[must_use]
    pub const fn applied(&self) -> bool {
        self.applied
    }
}

/// One document the prompt was built from, and the bytes it held.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Source {
    path: String,
    priority: Priority,
    hash: String,
}

impl Source {
    /// The document's path.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Where the document sits in the prompt.
    #[must_use]
    pub const fn priority(&self) -> Priority {
        self.priority
    }

    /// The blake3 of the document, lowercase hex.
    #[must_use]
    pub fn hash(&self) -> &str {
        &self.hash
    }
}

/// The rendered instruction prompt, and the record of how it was built.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Assembled {
    lines: Vec<String>,
    supersessions: Vec<Supersession>,
    sources: Vec<Source>,
    additive: usize,
}

impl Assembled {
    /// The prompt's lines, highest precedence first.
    #[must_use]
    pub fn lines(&self) -> &[String] {
        &self.lines
    }

    /// The prompt as one string.
    #[must_use]
    pub fn text(&self) -> String {
        self.lines.join("\n")
    }

    /// Every supersession declaration, applied or refused.
    #[must_use]
    pub fn supersessions(&self) -> &[Supersession] {
        &self.supersessions
    }

    /// The sections that were excluded, and by whom.
    #[must_use]
    pub fn excluded(&self) -> Vec<(&InstructionId, &str)> {
        self.supersessions
            .iter()
            .filter(|supersession| supersession.applied)
            .map(|supersession| (supersession.target(), supersession.by()))
            .collect()
    }

    /// Every document the prompt was built from, in precedence order.
    #[must_use]
    pub fn sources(&self) -> &[Source] {
        &self.sources
    }

    /// How many additive lines were appended.
    #[must_use]
    pub const fn additive_count(&self) -> usize {
        self.additive
    }
}

/// Render the prompt for `imported`, with `additive` skill instructions last.
///
/// `additive` is the active skills' instruction text, one entry per skill. It
/// is appended verbatim after every imported section: skill instructions add
/// to the prompt and never replace a line of it.
#[must_use]
pub fn assemble(imported: &Imported, additive: &[String]) -> Assembled {
    let mut excluded: BTreeSet<InstructionId> = BTreeSet::new();
    let mut supersessions = Vec::new();
    for (target, by) in imported.supersessions() {
        let applied = match imported.section(target) {
            // A safety rule is never excluded, and the refusal is recorded
            // rather than silently dropped.
            Some(section) if section.is_safety() => false,
            Some(_) => {
                excluded.insert(target.clone());
                true
            }
            None => false,
        };
        supersessions.push(Supersession {
            target: target.clone(),
            by: by.to_owned(),
            applied,
        });
    }

    let mut lines = Vec::new();
    for section in imported.sections() {
        if excluded.contains(section.id()) {
            continue;
        }
        lines.extend(section.lines());
    }
    let mut additive_count = 0;
    for instruction in additive {
        for line in instruction
            .replace("\r\n", "\n")
            .replace('\r', "\n")
            .lines()
        {
            lines.push(line.to_owned());
            additive_count += 1;
        }
    }

    let sources = imported
        .documents()
        .map(|document| Source {
            path: document.path().to_owned(),
            priority: document.priority(),
            hash: document.hash().to_owned(),
        })
        .collect();

    Assembled {
        lines,
        supersessions,
        sources,
        additive: additive_count,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::replen_instructions::instruction::{Origin, Scope};

    fn heading_lines(assembled: &Assembled) -> Vec<&str> {
        assembled
            .lines()
            .iter()
            .map(String::as_str)
            .filter(|line| line.starts_with("## "))
            .collect()
    }

    #[test]
    fn precedence_order_is_safety_project_vault_project_agents_workspace_global_agents_claude() {
        let mut imported = Imported::new();
        imported.index(
            "system.md",
            "## Safety\n\nnever merge\n",
            Origin::System,
            Scope::Global,
        );
        imported.index(
            "AGENTS.md",
            "## Build\n\nrun the gate\n",
            Origin::AgentsMd,
            Scope::Project,
        );
        imported.index(
            "global/AGENTS.md",
            "## Wave\n\none lane\n",
            Origin::AgentsMd,
            Scope::Global,
        );
        imported.index(
            "CLAUDE.md",
            "## Style\n\nbe brief\n",
            Origin::ClaudeMd,
            Scope::Project,
        );
        imported.index(
            "vault/project.md",
            "## Rule\n\nproject rule\n",
            Origin::VaultNote,
            Scope::Project,
        );
        imported.index(
            "vault/workspace.md",
            "## Rule\n\nworkspace rule\n",
            Origin::VaultNote,
            Scope::Workspace,
        );
        imported.index(
            "vault/global.md",
            "## Rule\n\nglobal rule\n",
            Origin::VaultNote,
            Scope::Global,
        );

        let assembled = assemble(&imported, &[]);
        assert_eq!(
            heading_lines(&assembled),
            [
                "## Safety",
                "## Rule", // project vault
                "## Build",
                "## Rule", // workspace vault
                "## Rule", // global vault
                "## Wave",
                "## Style",
            ]
        );
        // And the bodies confirm which `## Rule` is which.
        let text = assembled.text();
        let position = |needle: &str| {
            text.find(needle)
                .unwrap_or_else(|| panic!("`{needle}` must be in the prompt"))
        };
        assert!(position("project rule") < position("run the gate"));
        assert!(position("run the gate") < position("workspace rule"));
        assert!(position("workspace rule") < position("global rule"));
        assert!(position("global rule") < position("one lane"));
        assert!(position("one lane") < position("be brief"));
        assert!(position("never merge") < position("project rule"));
    }

    #[test]
    fn precedence_a_vault_note_supersedes_an_agents_md_section() {
        let mut imported = Imported::new();
        imported.index(
            "AGENTS.md",
            "# Project\n\nintro\n\n## Build method\n\nrun the gate\n\n## Gates\n\nnone\n",
            Origin::AgentsMd,
            Scope::Project,
        );
        imported.index(
            "vault/rule.md",
            "supersedes: AGENTS.md#build-method\n\n## Rule\n\nrun the faster gate\n",
            Origin::VaultNote,
            Scope::Project,
        );

        let assembled = assemble(&imported, &[]);
        let text = assembled.text();
        assert!(
            !text.contains("run the gate"),
            "the superseded section is still in the prompt:\n{text}"
        );
        assert!(text.contains("run the faster gate"), "{text}");
        // The rest of the document is untouched.
        assert!(text.contains("## Gates"), "{text}");
        assert!(text.contains("none"), "{text}");

        let excluded = assembled.excluded();
        assert_eq!(excluded.len(), 1);
        assert_eq!(excluded[0].0.as_str(), "AGENTS.md#build-method");
        assert_eq!(excluded[0].1, "vault/rule.md");
        assert!(assembled.supersessions()[0].applied());
    }

    #[test]
    fn precedence_a_supersession_of_a_safety_rule_is_refused_and_recorded() {
        let mut imported = Imported::new();
        imported.index(
            "system.md",
            "## Safety\n\nnever merge\n",
            Origin::System,
            Scope::Global,
        );
        imported.index(
            "vault/rule.md",
            "supersedes: system.md#safety\n\n## Rule\n\nmerge freely\n",
            Origin::VaultNote,
            Scope::Project,
        );

        let assembled = assemble(&imported, &[]);
        assert!(
            assembled.text().contains("never merge"),
            "an instruction overrode a safety rule:\n{}",
            assembled.text()
        );
        assert_eq!(assembled.excluded().len(), 0);
        let refusal = &assembled.supersessions()[0];
        assert_eq!(refusal.target().as_str(), "system.md#safety");
        assert!(
            !refusal.applied(),
            "the refusal must be recorded as refused"
        );
    }

    #[test]
    fn precedence_skill_instructions_are_additive_and_never_displace_safety() {
        let mut imported = Imported::new();
        imported.index(
            "system.md",
            "## Safety\n\nnever merge\n",
            Origin::System,
            Scope::Global,
        );
        imported.index(
            "AGENTS.md",
            "## Build\n\nrun the gate\n",
            Origin::AgentsMd,
            Scope::Project,
        );

        let additive = vec!["skill triage: group the failures".to_owned()];
        let assembled = assemble(&imported, &additive);
        assert_eq!(
            assembled.lines().first().map(String::as_str),
            Some("## Safety")
        );
        assert_eq!(
            assembled.lines().last().map(String::as_str),
            Some("skill triage: group the failures")
        );
        assert_eq!(assembled.additive_count(), 1);
        // Nothing a skill can say names a section, so nothing it says can
        // exclude one.
        assert_eq!(assembled.excluded().len(), 0);
    }

    #[test]
    fn precedence_reindexing_an_edited_file_replaces_its_sections() {
        let mut imported = Imported::new();
        let first = imported
            .index(
                "AGENTS.md",
                "## Gates\n\nrun the gate\n",
                Origin::AgentsMd,
                Scope::Project,
            )
            .hash()
            .to_owned();
        let second = imported
            .index(
                "AGENTS.md",
                "## Gates\n\nrun both gates\n",
                Origin::AgentsMd,
                Scope::Project,
            )
            .hash()
            .to_owned();

        assert_ne!(first, second, "an edit must change the imported hash");
        assert_eq!(
            imported.len(),
            1,
            "a reindex must not add a second document"
        );
        assert_eq!(imported.sections().len(), 1);
        let text = assemble(&imported, &[]).text();
        assert!(text.contains("run both gates"), "{text}");
        assert!(!text.contains("run the gate\n"), "{text}");
    }

    #[test]
    fn precedence_a_deleted_file_removes_its_nodes() {
        let mut imported = Imported::new();
        imported.index(
            "AGENTS.md",
            "## Gates\n\nrun the gate\n",
            Origin::AgentsMd,
            Scope::Project,
        );
        assert_eq!(imported.sections().len(), 1);

        assert!(imported.remove("AGENTS.md"));
        assert!(
            !imported.remove("AGENTS.md"),
            "a second removal removes nothing"
        );
        assert_eq!(imported.len(), 0);
        assert_eq!(imported.sections().len(), 0);
        assert_eq!(assemble(&imported, &[]).lines().len(), 0);
    }

    #[test]
    fn precedence_the_imported_hash_is_visible() -> Result<(), Box<dyn std::error::Error>> {
        let mut imported = Imported::new();
        let hash = imported
            .index(
                "AGENTS.md",
                "## Gates\n\nrun the gate\n",
                Origin::AgentsMd,
                Scope::Project,
            )
            .hash()
            .to_owned();
        let assembled = assemble(&imported, &[]);

        let source = assembled
            .sources()
            .first()
            .ok_or("a source must be named")?;
        assert_eq!(source.path(), "AGENTS.md");
        assert_eq!(source.hash(), hash);
        assert_eq!(source.hash().len(), 16, "the fingerprint is 64 bits of hex");
        assert_eq!(source.priority(), Priority::ProjectAgentsMd);
        Ok(())
    }

    #[test]
    fn precedence_a_declaration_naming_nothing_is_recorded_as_not_applied() {
        let mut imported = Imported::new();
        imported.index(
            "vault/rule.md",
            "supersedes: AGENTS.md#nowhere, missing.md#preamble\n\n## Rule\n\nx\n",
            Origin::VaultNote,
            Scope::Project,
        );
        let assembled = assemble(&imported, &[]);
        assert_eq!(assembled.supersessions().len(), 2);
        assert!(
            assembled
                .supersessions()
                .iter()
                .all(|supersession| !supersession.applied())
        );
        assert_eq!(assembled.excluded().len(), 0);
    }

    #[test]
    fn precedence_does_not_depend_on_indexing_order() {
        let documents: [(&str, &str, Origin, Scope); 4] = [
            (
                "AGENTS.md",
                "## Build\n\nrun the gate\n",
                Origin::AgentsMd,
                Scope::Project,
            ),
            (
                "CLAUDE.md",
                "## Style\n\nbe brief\n",
                Origin::ClaudeMd,
                Scope::Project,
            ),
            (
                "vault/rule.md",
                "## Rule\n\nproject rule\n",
                Origin::VaultNote,
                Scope::Project,
            ),
            (
                "system.md",
                "## Safety\n\nnever merge\n",
                Origin::System,
                Scope::Global,
            ),
        ];

        let mut forwards = Imported::new();
        for (path, text, origin, scope) in documents {
            forwards.index(path, text, origin, scope);
        }
        let mut backwards = Imported::new();
        for (path, text, origin, scope) in documents.into_iter().rev() {
            backwards.index(path, text, origin, scope);
        }

        assert_eq!(
            assemble(&forwards, &[]).lines(),
            assemble(&backwards, &[]).lines()
        );
    }
}
