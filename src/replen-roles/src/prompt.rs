//! A role's prompt: the file, its version, and its fingerprint.
//!
//! # The file is the prompt, and the version is in the file
//!
//! Every role has one Markdown file under this crate's `prompts/`, and its first line is a
//! header:
//!
//! ```text
//! <!-- replen-prompt role=plan version=1 -->
//! ```
//!
//! The header is parsed, never assumed: a file whose header is missing, names
//! another role, or carries a version that is not a positive integer is refused
//! when the role is built. The role is named in the file as well as by the file,
//! so a copy-paste that puts the reviewer's prompt behind the implementer's role
//! is caught here rather than by a reviewer reading a run that behaved strangely.
//!
//! # The fingerprint
//!
//! `Prompt::fingerprint` is a 64-bit FNV-1a hash of the file's bytes, rendered
//! as sixteen hex digits. It is a fingerprint and not a cryptographic digest: it
//! answers "is this the same prompt", which is what a run record needs, and it
//! answers it with a pure function and no dependency. A prompt that changes
//! without its version changing is exactly what a pinned fingerprint test
//! catches, and that is the property `SPEC.md` asks for when it says the prompt
//! version is in the run record: a run can be replayed against the prompt it
//! ran under, and a difference is visible rather than remembered.
//!
//! # Why the files are embedded
//!
//! A prompt is part of the harness, not an operator setting: `ADR-0003` rule 3
//! says no layer fetches code at run time, and a prompt read from a path at run
//! time is a prompt that can differ between two replays of one event log.
//! [`include_str!`] makes the bytes a property of the binary, so the fingerprint
//! is a compile-time constant and the five prompts ship with the crate that
//! describes the roles.

use crate::replen_roles::error::RoleError;
use crate::replen_roles::role::RoleId;

/// The prefix every prompt file's first line starts with.
const HEADER_PREFIX: &str = "<!-- replen-prompt ";

/// The suffix every prompt file's first line ends with.
const HEADER_SUFFIX: &str = " -->";

/// The offset basis of FNV-1a, 64-bit.
const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;

/// The prime of FNV-1a, 64-bit.
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

const PLAN: &str = include_str!("../prompts/plan.md");
const IMPLEMENTER: &str = include_str!("../prompts/implementer.md");

/// The file a role's prompt lives in, and its bytes.
///
/// The path is the prompt's stable name, so a run record reads the same spelling
/// wherever the crate ships the file.
#[must_use]
pub const fn source(role: RoleId) -> (&'static str, &'static str) {
    match role {
        RoleId::Plan => ("prompts/plan.md", PLAN),
        RoleId::Implementer => ("prompts/implementer.md", IMPLEMENTER),
    }
}

/// One role's prompt, read and checked.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Prompt {
    role: RoleId,
    version: u32,
    fingerprint: u64,
    file: &'static str,
    text: &'static str,
}

impl Prompt {
    /// Read the prompt of `role`.
    ///
    /// # Errors
    ///
    /// [`RoleError::Prompt`] when the file's header is missing or malformed, and
    /// [`RoleError::PromptRole`] when it names another role.
    pub fn of(role: RoleId) -> Result<Self, RoleError> {
        let (file, text) = source(role);
        Self::parse(role, file, text)
    }

    /// Read one prompt file into a prompt for `role`.
    pub(crate) fn parse(
        role: RoleId,
        file: &'static str,
        text: &'static str,
    ) -> Result<Self, RoleError> {
        let (found, version) = header(file, text)?;
        if found != role {
            return Err(RoleError::PromptRole {
                file,
                expected: role,
                found,
            });
        }
        Ok(Self {
            role,
            version,
            fingerprint: fingerprint(text.as_bytes()),
            file,
            text,
        })
    }

    /// The role the prompt is for.
    #[must_use]
    pub const fn role(&self) -> RoleId {
        self.role
    }

    /// The version the file declares.
    #[must_use]
    pub const fn version(&self) -> u32 {
        self.version
    }

    /// The fingerprint of the file's bytes, as sixteen hex digits.
    #[must_use]
    pub fn hash(&self) -> String {
        format!("{:016x}", self.fingerprint)
    }

    /// The file, relative to the repository root.
    #[must_use]
    pub const fn file(&self) -> &'static str {
        self.file
    }

    /// The prompt text, which is the file's bytes and includes the header.
    ///
    /// The header stays in: it is an HTML comment, so a reader does not see it,
    /// and a model that does see it knows which prompt it is running under.
    #[must_use]
    pub const fn text(&self) -> &'static str {
        self.text
    }
}

/// Parse the header line: the role it names and the version it declares.
fn header(file: &'static str, text: &'static str) -> Result<(RoleId, u32), RoleError> {
    let first = text.lines().next().unwrap_or_default();
    let inner = first
        .strip_prefix(HEADER_PREFIX)
        .and_then(|rest| rest.strip_suffix(HEADER_SUFFIX))
        .ok_or_else(|| RoleError::Prompt {
            file,
            reason: format!(
                "the first line is not `{HEADER_PREFIX}role=<role> version=<n>{HEADER_SUFFIX}`"
            ),
        })?;
    let mut role: Option<RoleId> = None;
    let mut version: Option<u32> = None;
    for token in inner.split_whitespace() {
        let Some((key, value)) = token.split_once('=') else {
            return Err(RoleError::Prompt {
                file,
                reason: format!("`{token}` is not `key=value`"),
            });
        };
        match key {
            "role" => {
                if role.is_some() {
                    return Err(RoleError::Prompt {
                        file,
                        reason: String::from("`role` is declared twice"),
                    });
                }
                role = Some(RoleId::parse(value)?);
            }
            "version" => {
                if version.is_some() {
                    return Err(RoleError::Prompt {
                        file,
                        reason: String::from("`version` is declared twice"),
                    });
                }
                let parsed: u32 = value.parse().map_err(|_| RoleError::Prompt {
                    file,
                    reason: format!("`{value}` is not a version number"),
                })?;
                if parsed == 0 {
                    return Err(RoleError::Prompt {
                        file,
                        reason: String::from("a version starts at 1"),
                    });
                }
                version = Some(parsed);
            }
            other => {
                return Err(RoleError::Prompt {
                    file,
                    reason: format!(
                        "`{other}` is not a header key; the keys are `role` and `version`"
                    ),
                });
            }
        }
    }
    let (Some(role), Some(version)) = (role, version) else {
        return Err(RoleError::Prompt {
            file,
            reason: String::from("the header must declare `role` and `version`"),
        });
    };
    Ok((role, version))
}

/// FNV-1a, 64-bit, over the bytes.
///
/// A fingerprint, not a digest: see the module documentation for what it is for
/// and what it is not.
fn fingerprint(bytes: &[u8]) -> u64 {
    let mut hash = FNV_OFFSET;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::{Prompt, fingerprint, source};
    use crate::replen_roles::error::RoleError;
    use crate::replen_roles::role::RoleId;

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    /// The version and fingerprint each prompt shipped with.
    ///
    /// Pinned on purpose: editing a prompt changes its fingerprint, so a
    /// prompt edit is a visible diff in this table and a version bump is a
    /// decision rather than an omission.
    const PINNED: [(RoleId, u32, &str); 2] = [
        (RoleId::Plan, 13, "96ad8569009e4ea0"),
        (RoleId::Implementer, 8, "de14c58e970d23d8"),
    ];

    #[test]
    fn every_role_has_a_prompt_with_a_version_and_a_fingerprint() -> Fallible {
        for role in RoleId::ALL {
            let prompt = Prompt::of(role)?;
            assert_eq!(prompt.role(), role);
            assert!(prompt.version() >= 1, "{role} has no version");
            assert_eq!(
                prompt.hash().len(),
                16,
                "{role}'s hash is not sixteen digits"
            );
            assert!(prompt.text().starts_with("<!-- replen-prompt "));
            assert!(
                prompt.text().lines().count() > 10,
                "{role}'s prompt is a stub"
            );
        }
        Ok(())
    }

    #[test]
    fn the_prompt_versions_and_fingerprints_are_the_pinned_ones() -> Fallible {
        for (role, version, hash) in PINNED {
            let prompt = Prompt::of(role)?;
            assert_eq!(prompt.version(), version, "{role} changed version");
            assert_eq!(prompt.hash(), hash, "{role} changed without a version bump");
        }
        Ok(())
    }

    /// What the implementer's prompt is asked for: the closing, not the report.
    ///
    /// A6.6 moved the report's five derived fields to the loop (`ADR-0013`).
    /// The fingerprint above already reddens when the text changes, but it
    /// cannot say *what* changed; this test says which contract the text
    /// carries, so a revert to the whole-object instruction fails with a
    /// sentence rather than a hash.
    #[test]
    fn the_implementer_prompt_asks_for_the_closing_and_not_the_report() -> Fallible {
        let text = Prompt::of(RoleId::Implementer)?.text();
        // The three fields the model writes, as keys of its answer.
        for field in ["\"summary\"", "\"suggestions\"", "\"questions\""] {
            assert!(text.contains(field), "the closing does not name {field}");
        }
        assert!(
            text.contains("The loop derives the other five fields"),
            "the prompt does not say the loop derives the report"
        );
        // The outcome row names every condition `finish` applies, so a reader
        // does not expect `in-review` from a run the loop blocks.
        assert!(
            text.contains("no ceiling was reached"),
            "the outcome row omits the ceiling"
        );
        assert!(
            text.contains("no green gate is left uncommitted"),
            "the outcome row omits the uncommitted green gate"
        );
        // The old contract is gone: the model is not handed a report to fill.
        for key in [
            "\"outcome\"",
            "\"commit\"",
            "\"files\"",
            "\"evidence\"",
            "\"deviations\"",
        ] {
            assert!(
                !text.contains(key),
                "the implementer is still asked to write {key}"
            );
        }
        assert!(
            !text.contains("Your answer is one JSON object, checked"),
            "the whole-object instruction is still in the prompt"
        );
        assert!(
            text.contains("answer in prose"),
            "the session mode does not ask for prose"
        );
        assert!(
            text.contains("ai.operator.ask"),
            "the session mode does not name the operator ask"
        );
        Ok(())
    }

    /// What the plan agent's prompt is asked for: slices and the epic contract.
    ///
    /// The fingerprint above reddens when the text changes but cannot say what
    /// changed. This says which rule the text carries, so a revert to a
    /// day-sized step fails with a sentence rather than a hash.
    ///
    /// The text is compared with its whitespace collapsed: a rule is a
    /// sentence, and re-wrapping a paragraph must not be the thing that reddens
    /// the check. `A6.19` rewrote the prompt to fit its budget and moved two of
    /// these phrases across a line boundary, which is not a change to the rule.
    #[test]
    fn the_plan_prompt_states_the_slice_and_interface_rules() -> Fallible {
        let text = Prompt::of(RoleId::Plan)?;
        let flat = text.text().split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            flat.contains("one behaviour, one crate's worth of paths, one evidence command"),
            "the prompt does not define a slice"
        );
        assert!(
            flat.contains("is an epic whose children each carry one slice"),
            "the prompt does not say an oversized change is an epic"
        );
        assert!(
            flat.contains("protocol shape, the names"),
            "the prompt does not say the epic carries the contract"
        );
        assert!(
            flat.contains("is a finding against the epic"),
            "the prompt does not say a child may not change the contract"
        );
        Ok(())
    }

    /// What the plan prompt is asked for about research, and what it must not
    /// say.
    ///
    /// The rule this test holds is the item's: research is evidence, not a
    /// flag. The prompt names the four things a plan's record carries, refuses
    /// the summary, and says a degraded source is not an empty one.
    #[test]
    fn the_plan_prompt_states_the_research_rule() -> Fallible {
        let prompt = Prompt::of(RoleId::Plan)?;
        let text = prompt
            .text()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        for phrase in [
            "A finding is a mechanism, not a summary",
            "`degraded`",
            "no prior art exists",
            "Research never blocks",
            "\"research\"",
        ] {
            assert!(text.contains(phrase), "the prompt does not say {phrase}");
        }
        // The defect the item exists to prevent: a flag standing in for the
        // record. The prompt never asks for one.
        for flag in ["\"researched\":", "researched: yes", "\"did_research\""] {
            assert!(
                !text.contains(flag),
                "the prompt asks for a research flag: {flag}"
            );
        }
        Ok(())
    }

    #[test]
    fn the_plan_prompt_states_the_verification_and_webfetch_rules() -> Fallible {
        let prompt = Prompt::of(RoleId::Plan)?;
        let text = prompt
            .text()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        for phrase in [
            "webfetch",
            "offscreen",
            "mcp:<server>/<tool>",
            "fixed `seed`",
            "harness MCP",
            "screenshots",
            "accessed_at",
        ] {
            assert!(text.contains(phrase), "the prompt does not say {phrase}");
        }
        Ok(())
    }

    /// What the plan prompt is asked for about the workspace plan, and what it
    /// must not allow.
    ///
    /// The artifact is `.replen/plans/<name>.json` and the only writer is
    /// `replen.todo`; the prompt says so, names every step of the sequence,
    /// and keeps the REPL to those calls.
    #[test]
    fn the_plan_prompt_requires_the_todo_plan_workflow() -> Fallible {
        let prompt = Prompt::of(RoleId::Plan)?;
        let text = prompt
            .text()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        for phrase in [
            "replen.todo",
            "plan_set_meta",
            "adr_add",
            "adr_record_attestation",
            "adr_record_user_decision",
            "add_task",
            "validate_plan",
            "plan_render",
            ".replen/plans/<name>.json",
            "evidence=[{kind, command, statement}]",
            "sources=[{identifier, accessed_at}]",
            "Never self-attest",
            "adr-user-decision-missing",
            "leave those three errors",
            "Never call `accept_plan`",
            "only those `replen.todo` plan calls",
        ] {
            assert!(text.contains(phrase), "the prompt does not say {phrase}");
        }
        for forbidden in [
            "You may author declarative harness manifests",
            "compose a plan edit",
        ] {
            assert!(
                !text.contains(forbidden),
                "the prompt still carries {forbidden}"
            );
        }
        Ok(())
    }

    #[test]
    fn no_two_prompts_share_a_fingerprint() -> Fallible {
        let mut hashes: Vec<String> = Vec::new();
        for role in RoleId::ALL {
            hashes.push(Prompt::of(role)?.hash());
        }
        let before = hashes.len();
        hashes.sort_unstable();
        hashes.dedup();
        assert_eq!(hashes.len(), before, "two roles ship the same prompt");
        Ok(())
    }

    #[test]
    fn a_prompt_naming_another_role_is_refused() {
        let (file, text) = source(RoleId::Plan);
        let error = Prompt::parse(RoleId::Implementer, file, text);
        assert!(matches!(
            error,
            Err(RoleError::PromptRole {
                found: RoleId::Plan,
                ..
            })
        ));
    }

    #[test]
    fn a_malformed_header_is_refused() {
        let cases = [
            "# Reviewer\n",
            "<!-- replen-prompt reviewer version=1 -->\n",
            "<!-- replen-prompt role=plan version=zero -->\n",
            "<!-- replen-prompt role=plan version=0 -->\n",
            "<!-- replen-prompt role=plan -->\n",
            "<!-- replen-prompt role=plan version=1 author=me -->\n",
            "<!-- replen-prompt role=nope version=1 -->\n",
        ];
        for text in cases {
            let error = Prompt::parse(RoleId::Plan, "prompts/plan.md", text);
            assert!(error.is_err(), "{text:?} was accepted");
        }
    }

    #[test]
    fn the_fingerprint_is_a_pure_function_of_the_bytes() {
        assert_eq!(fingerprint(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fingerprint(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(fingerprint(b"a"), fingerprint(b"a"));
        assert_ne!(fingerprint(b"a"), fingerprint(b"b"));
    }
}
