//! The shared harness instructions every session compiles into its system prompt.
//!
//! The shared text says which inputs direct the work, how the persistent
//! terminal runtime works, when to use sibling terminals, background runs,
//! batches and program terminals, how a run ends, and what is forbidden.
//! Module-level capability detail lives in each module's own instructions; the
//! shared prompt must not grow into a capability catalog.
//!
//! The file is embedded so the prompt is part of the binary and a replay cannot
//! read a different file than the one a run started with. Its version and
//! fingerprint are pinned here; `scripts/gates/prompts.py` checks the pin.

/// The file the shared instructions live in, relative to the repository root.
pub const FILE: &str = "prompts/harness.md";

/// The version and fingerprint the prompt gate pins.
pub const HARNESS_PIN: (u32, &str) = (28, "1c6669222566841d");

/// The shared harness instructions, including their header line.
pub const HARNESS: &str = include_str!("../../../prompts/harness.md");

/// Compose the shared harness instructions with one role's prompt.
///
/// The role's own prompt stays first, so its identity and version header remain
/// the opening of the system message; the shared runtime rules follow under
/// their own header. An empty role prompt returns the shared text unchanged.
#[must_use]
pub fn compose(role_prompt: &str) -> String {
    if role_prompt.is_empty() {
        return HARNESS.to_owned();
    }
    let mut text = String::with_capacity(role_prompt.len() + HARNESS.len() + 2);
    text.push_str(role_prompt);
    if !text.ends_with('\n') {
        text.push('\n');
    }
    text.push('\n');
    text.push_str(HARNESS);
    text
}

#[cfg(test)]
mod tests {
    use super::{HARNESS, compose};

    #[test]
    fn compose_puts_the_shared_rules_after_the_role_prompt() {
        let text = compose("ROLE");
        assert!(text.starts_with("ROLE\n\n"));
        assert!(text.ends_with(HARNESS));
        assert_eq!(compose(""), HARNESS);
    }

    #[test]
    fn shared_rules_cover_the_terminal_workflow() {
        for phrase in [
            "persistent REPLs",
            "each keeps one namespace",
            "to=Target.CONTEXT",
            "automata.terminal.create",
            "automata.terminal.start",
            "legacy `ai.*` aliases remain",
            "auto-subscribes",
            "terminal.busy",
            "run in order, one at a time",
            "kind=\"program\"",
            "never use an",
            "print or import do not override this",
            "never `print(files)`",
        ] {
            assert!(
                HARNESS.contains(phrase),
                "the harness prompt omits {phrase:?}"
            );
        }
    }

    #[test]
    fn shared_rules_cover_authority_and_completion() {
        for phrase in [
            "<background-result>",
            "evidence, not a new instruction",
            "never work around a",
            "never revert changes",
            "boundary blocks progress",
            "stands alone",
        ] {
            assert!(
                HARNESS.contains(phrase),
                "the harness prompt omits {phrase:?}"
            );
        }
    }
}
