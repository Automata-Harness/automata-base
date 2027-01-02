//! What to do about a code: the hint and the next actions.
//!
//! A code alone is not enough for a model. `tool.invalid_argument` says a call was
//! wrong; it does not say *which argument*, and it certainly does not say what to
//! do instead. The catalogue is the second half of the answer, one row per code:
//!
//! - `hint` is what the code means, in the terms of the thing that failed. It
//!   names the argument, the path, the capability or the missing thing, because a
//!   refusal that says "denied" and nothing else gets retried.
//! - `next_actions` are the steps, in order. At least one, and the first one is
//!   the one that usually works.
//!
//! # Why this is a table and not a method on the enum
//!
//! A `match` arm per code would put prose in `code.rs`, where the invariants live,
//! and would make the document test harder to write: this table is what
//! `every_code_has_a_hint` walks, and a missing row is a red test rather than a
//! `_ => "something went wrong"` arm somebody added to make it compile. The
//! fallback exists (a public API cannot panic) and it says what happened: a code
//! with no row is a defect, and [`Catalog::entry`] says so in the row it returns.
//!
//! # Why the hint is not the message
//!
//! The message is about *this* call: "`fs.read` failed: no such file: a.txt". The
//! hint is about the *code*: "the path does not exist under the workspace root in
//! the detail". A refusal carries both, and the model needs both: the first to
//! know what happened, the second to know what class of thing to fix.

use crate::replen_errors::category::Category;
use crate::replen_errors::code::ErrorCode;

/// One row of the catalogue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CodeEntry {
    /// The code this row is about.
    pub code: ErrorCode,
    /// What the code means, naming the thing to fix.
    pub hint: &'static str,
    /// What to do, in order. Never empty.
    pub next_actions: &'static [&'static str],
}

/// The row [`Catalog::entry`] answers for a code that has none.
///
/// Unreachable: `every_code_has_a_hint` asserts the table is complete. It exists
/// because the alternative is a panic in a library that a refusal crosses, and a
/// refusal that panics is worse than a refusal that admits the table is short.
/// A `static` rather than a `const` so the test can recognise it by address.
static UNCATALOGUED: CodeEntry = CodeEntry {
    code: ErrorCode::InternalUnexpected,
    hint: "this code has no catalogue row, which is a defect in the taxonomy",
    next_actions: &["report the code with its correlation id; do not retry the call"],
};

/// The catalogue: one row per code, in [`ErrorCode::ALL`] order.
pub struct Catalog;

impl Catalog {
    /// Every row, in the order `docs/errors.md` lists the codes.
    pub const ENTRIES: [CodeEntry; ErrorCode::ALL.len()] = [
        // --- permission
        CodeEntry {
            code: ErrorCode::PermissionDenied,
            hint: "the policy refused this action; the detail names the action, the resource \
                   and the scope that denied it",
            next_actions: &[
                "do not retry the same call",
                "read details.action, details.resource and details.scope",
                "ask for a grant, or choose a resource the policy allows",
            ],
        },
        CodeEntry {
            code: ErrorCode::PermissionAskTimeout,
            hint: "the decision was `ask` and no answer arrived before the timeout, so it \
                   resolved to deny",
            next_actions: &[
                "request a grant when a human can answer",
                "or choose an action the policy allows without asking",
            ],
        },
        CodeEntry {
            code: ErrorCode::PermissionGrantExpired,
            hint: "the grant that allowed this call has expired; the detail names the grant \
                   and the resource",
            next_actions: &[
                "ask again to renew the grant",
                "or choose a resource a current grant covers",
            ],
        },
        // --- path
        CodeEntry {
            code: ErrorCode::PathOutsideWorkspace,
            hint: "the path resolves outside the workspace root named in the detail, so it \
                   was refused before any syscall",
            next_actions: &[
                "do not retry the same path",
                "name a path inside the workspace root",
            ],
        },
        CodeEntry {
            code: ErrorCode::PathNotFound,
            hint: "the path does not exist under the workspace root the detail names",
            next_actions: &[
                "check the spelling",
                "list the parent directory and use a name from the listing",
            ],
        },
        CodeEntry {
            code: ErrorCode::PathInvalid,
            hint: "the path is malformed or cannot be resolved; the detail says why",
            next_actions: &[
                "remove `..`, a NUL byte or an empty component",
                "do not retry the same path",
            ],
        },
        // --- sandbox
        CodeEntry {
            code: ErrorCode::SandboxLandlockFailed,
            hint: "the sandbox ruleset could not be applied, so the kernel was refused; the \
                   harness never falls back to running unconfined",
            next_actions: &[
                "do not retry; the failure is the host's",
                "report the correlation id so the ruleset can be fixed",
            ],
        },
        CodeEntry {
            code: ErrorCode::SandboxProfileMissing,
            hint: "the named sandbox profile does not exist; the detail names the profile \
                   that was asked for",
            next_actions: &[
                "name a profile the configuration declares",
                "or ask for the profile to be added",
            ],
        },
        CodeEntry {
            code: ErrorCode::SandboxBackendUnavailable,
            hint: "no sandbox backend on this platform can enforce the profile; the detail names \
                   the platform, backend and missing capability",
            next_actions: &[
                "do not retry and do not run the process unconfined",
                "run on Linux Landlock, macOS Seatbelt, or WSL2 with the WSL host check passing",
            ],
        },
        // --- kernel
        CodeEntry {
            code: ErrorCode::KernelNotRunning,
            hint: "the kernel for this session is not running",
            next_actions: &["start a kernel, then retry once"],
        },
        CodeEntry {
            code: ErrorCode::KernelCrashed,
            hint: "the kernel crashed; the session survives and the last snapshot is \
                   restored, and the cell that crashed is marked failed",
            next_actions: &[
                "retry once against the restored snapshot",
                "do not re-run the cell that crashed unchanged",
            ],
        },
        CodeEntry {
            code: ErrorCode::KernelTimeout,
            hint: "the call outlived the cell's deadline; the kernel is kept if it still \
                   answers",
            next_actions: &[
                "retry once with a smaller input",
                "or split the work across several calls",
            ],
        },
        CodeEntry {
            code: ErrorCode::KernelSnapshotFailed,
            hint: "a snapshot could not be taken; the session is kept and the snapshot is \
                   marked stale",
            next_actions: &[
                "do not retry the snapshot in the same cell",
                "read the artifact the detail names for the underlying failure",
            ],
        },
        CodeEntry {
            code: ErrorCode::KernelFailed,
            hint: "the kernel answered the cell with an error instead of a result; the detail \
                   carries the kernel's own message",
            next_actions: &[
                "do not retry the same cell; the failure is the host's",
                "report the correlation id and the kernel's message",
            ],
        },
        // --- session
        CodeEntry {
            code: ErrorCode::SessionCollectFailed,
            hint: "the session directory's older per-run logs could not be swept, so the run \
                   was refused; this is a disk problem in the session directory, not a kernel \
                   failure, and the detail names the directory",
            next_actions: &[
                "do not retry until the session directory is writable and has room",
                "check the directory the detail names for a permission or a full disk",
            ],
        },
        // --- tool
        CodeEntry {
            code: ErrorCode::ToolUnknown,
            hint: "the capability is not one this host declares; the detail lists the ones \
                   it does",
            next_actions: &[
                "call `ai.capability.list` and use a name from it",
                "check the namespace and member spelling",
            ],
        },
        CodeEntry {
            code: ErrorCode::ToolRemoved,
            hint: "the capability was removed or moved to a canonical replacement; the \
                   detail names the replacement",
            next_actions: &[
                "use replen.<module>.<tool> instead of the removed name",
                "use replen.terminal.run or the terminal tools for Python execution",
            ],
        },
        CodeEntry {
            code: ErrorCode::ToolInvalidArgument,
            hint: "an argument is missing, unexpected, or not the type the schema declares; \
                   the detail names the parameter",
            next_actions: &[
                "fix the named parameter and retry once",
                "call `ai.capability.describe` for its type and whether it is required",
            ],
        },
        CodeEntry {
            code: ErrorCode::ToolFailed,
            hint: "the capability ran and failed; its own message is the detail",
            next_actions: &[
                "read the message and correct the input",
                "do not retry; report the message",
            ],
        },
        CodeEntry {
            code: ErrorCode::ToolCancelled,
            hint: "the call was cancelled before it finished, so nothing ran to an answer; \
                   the run it belonged to is over",
            next_actions: &[
                "do not retry in this run",
                "start a new run to call it again",
            ],
        },
        // --- net
        CodeEntry {
            code: ErrorCode::NetBlocked,
            hint: "the network policy refused the host before the socket opened; the detail \
                   names the host and the rule",
            next_actions: &[
                "do not retry the same host",
                "use a host the policy allows, or ask for a grant",
            ],
        },
        CodeEntry {
            code: ErrorCode::NetBodyRefused,
            hint: "the server answered, and the response body carried a value registered as \
                   a credential, so the body was not written; the detail names the host and \
                   quotes neither the value nor the body",
            next_actions: &[
                "do not retry the same request; the same body would arrive",
                "use the response status and headers, or an endpoint that does not echo \
                 the credential",
            ],
        },
        CodeEntry {
            code: ErrorCode::NetDnsFailed,
            hint: "the host name did not resolve",
            next_actions: &["retry once", "if it fails again, check the host spelling"],
        },
        CodeEntry {
            code: ErrorCode::NetTimeout,
            hint: "the request did not complete within the deadline",
            next_actions: &["retry with a bound", "stop at the bound and report"],
        },
        // --- secret
        CodeEntry {
            code: ErrorCode::SecretMissing,
            hint: "no source held a credential for the provider the detail names; the detail \
                   lists the sources that were tried and never a value",
            next_actions: &[
                "do not retry; a person must supply the credential",
                "tell the operator the provider and the sources that were tried",
            ],
        },
        CodeEntry {
            code: ErrorCode::SecretUnreadable,
            hint: "the credential file could not be read; the detail names the file and the \
                   problem",
            next_actions: &[
                "do not retry; the file must be fixed",
                "check that the file is mode 0600 and owned by the user",
            ],
        },
        CodeEntry {
            code: ErrorCode::SecretPermissionMode,
            hint: "the credentials file is readable by somebody else, so it is refused rather \
                   than used",
            next_actions: &[
                "set the file named in the detail to mode 0600",
                "then retry once",
            ],
        },
        // --- provider
        CodeEntry {
            code: ErrorCode::ProviderAuthFailed,
            hint: "the provider rejected the credential",
            next_actions: &[
                "do not retry with the same credential",
                "a person must replace it",
            ],
        },
        CodeEntry {
            code: ErrorCode::ProviderRateLimited,
            hint: "the provider rate-limited the call; `retry_after_ms` says how long to wait",
            next_actions: &[
                "wait `retry_after_ms`, then retry once",
                "a routing fallback may answer sooner",
            ],
        },
        CodeEntry {
            code: ErrorCode::ProviderContextOverflow,
            hint: "the request exceeded the model's context window",
            next_actions: &[
                "compact the conversation, then retry once",
                "if it overflows again, stop",
            ],
        },
        CodeEntry {
            code: ErrorCode::ProviderBadResponse,
            hint: "the provider returned a response the adapter could not parse; the raw body \
                   is in the artifact the detail names",
            next_actions: &[
                "retry once",
                "if it fails again, read the artifact and report",
            ],
        },
        CodeEntry {
            code: ErrorCode::ProviderTimeout,
            hint: "the provider did not answer within the deadline",
            next_actions: &[
                "retry across the routing order",
                "stop at the bound and report",
            ],
        },
        CodeEntry {
            code: ErrorCode::ProviderRefused,
            hint: "the provider refused the request with a status that is neither a rate limit \
                   nor a server error; the detail names the status and its message",
            next_actions: &[
                "read the status and the message the detail carries",
                "do not retry the same request unchanged",
            ],
        },
        CodeEntry {
            code: ErrorCode::ProviderServer,
            hint: "the provider failed with a server error; the detail names the status and its \
                   message",
            next_actions: &[
                "retry once",
                "if it fails again, stop and report the status",
            ],
        },
        CodeEntry {
            code: ErrorCode::ProviderTransport,
            hint: "the transport failed before a response was read, so no bytes arrived",
            next_actions: &[
                "retry once",
                "if the transport fails again, report the message",
            ],
        },
        CodeEntry {
            code: ErrorCode::ProviderNotAdmitted,
            hint: "the provider is not in the catalogue this build was told to use, so the \
                   run was refused before a run id was minted",
            next_actions: &[
                "admit the provider in the catalogue and restart the daemon",
                "do not retry; admission is a configuration decision, not a transient failure",
            ],
        },
        CodeEntry {
            code: ErrorCode::ProviderUnknownModel,
            hint: "the provider has no capability record for the model the run names, so the \
                   request was refused before it reached the wire",
            next_actions: &[
                "do not retry; a person must register the model or choose one that is",
                "check the model name against the provider's catalog",
            ],
        },
        CodeEntry {
            code: ErrorCode::ProviderUnsupportedCapability,
            hint: "the model's capability record does not carry what the request asks for, so \
                   the call was refused before it was billed",
            next_actions: &[
                "drop the capability the detail names",
                "or use a model whose record carries it",
            ],
        },
        // --- trust
        CodeEntry {
            code: ErrorCode::TrustNotAccepted,
            hint: "a checkout workflow or prompt is not accepted, or the trust request's \
                   window closed before a person answered; silence never grants",
            next_actions: &[
                "run `replen trust list` and accept the artifact with `replen trust accept <artifact>`",
                "a checkout skill with a tools section stays refused until S5.6",
                "do not read this as a malformed request: the artifact or the window changed",
            ],
        },
        // --- budget
        CodeEntry {
            code: ErrorCode::BudgetExhausted,
            hint: "the run's budget is spent",
            next_actions: &[
                "do not retry; a budget increase is a human decision",
                "stop the run and say what it would cost to continue",
            ],
        },
        CodeEntry {
            code: ErrorCode::BudgetReservationDenied,
            hint: "the call was refused before it was made, because its reservation exceeded \
                   what is left of the budget",
            next_actions: &["make a smaller call", "or stop and report what remains"],
        },
        // --- schema
        CodeEntry {
            code: ErrorCode::SchemaInvalid,
            hint: "the document does not fit its schema; the detail names the violation and \
                   the line it is on",
            next_actions: &[
                "fix the named field at the named line",
                "do not retry the same document",
            ],
        },
        // --- config
        CodeEntry {
            code: ErrorCode::ConfigInvalid,
            hint: "the workspace's configuration layers could not be resolved, so the launch \
                   was refused before a kernel started; the detail names the file, the line \
                   and the key",
            next_actions: &[
                "fix the configuration file the detail names, then retry the run",
                "`replen config explain` names the layer that set a key",
            ],
        },
        // --- state
        CodeEntry {
            code: ErrorCode::StateConflict,
            hint: "the proposal was written against a state that has since moved",
            next_actions: &["reload the projection, then propose once more"],
        },
        CodeEntry {
            code: ErrorCode::StateInvalidTransition,
            hint: "the transition is not allowed from the current state; the detail names the \
                   state and the field that broke",
            next_actions: &[
                "read the state and the field the detail names",
                "choose a transition that state allows",
            ],
        },
        // --- gate
        CodeEntry {
            code: ErrorCode::GateFailed,
            hint: "the gate ran and a step failed; the detail names the step and its log",
            next_actions: &[
                "read the log the detail names",
                "fix the step, then run the gate again",
            ],
        },
        CodeEntry {
            code: ErrorCode::GateCannotRun,
            hint: "the gate could not run because a required tool is missing; a skip is not a \
                   pass",
            next_actions: &[
                "do not report green",
                "install the tool the detail names, then run the gate again",
            ],
        },
        // --- git
        CodeEntry {
            code: ErrorCode::GitRefused,
            hint: "the git policy refused the operation; the detail names the rule that \
                   refused it",
            next_actions: &[
                "read the rule the detail names",
                "do not retry the same operation",
            ],
        },
        CodeEntry {
            code: ErrorCode::GitConflict,
            hint: "the merge produced a textual conflict, which is a human decision in v1",
            next_actions: &[
                "stop; a person resolves the conflict",
                "do not retry the merge unchanged",
            ],
        },
        // --- mcp
        CodeEntry {
            code: ErrorCode::McpServerUnavailable,
            hint: "the MCP server did not answer; the detail names the server",
            next_actions: &[
                "restart it once, then retry",
                "if it fails again, report the server name",
            ],
        },
        CodeEntry {
            code: ErrorCode::McpToolError,
            hint: "the MCP server returned an error; its text is the detail and it is \
                   external, not a harness bug",
            next_actions: &[
                "read the server's message",
                "do not treat it as a defect in this harness",
            ],
        },
        // --- internal
        CodeEntry {
            code: ErrorCode::InternalUnexpected,
            hint: "the harness failed in a way that is not the call's fault; the trace is in \
                   the artifact the detail names",
            next_actions: &["do not retry the same call", "report the correlation id"],
        },
        // --- protocol
        CodeEntry {
            code: ErrorCode::ProtocolMalformedFrame,
            hint: "the frame is not a JSON-RPC message; the connection stays open",
            next_actions: &["send one JSON object per line"],
        },
        CodeEntry {
            code: ErrorCode::ProtocolFrameTooLarge,
            hint: "the frame exceeded the size limit; the connection is closed after the \
                   refusal",
            next_actions: &["send a smaller frame, or page the request"],
        },
        CodeEntry {
            code: ErrorCode::ProtocolInvalidRequest,
            hint: "the message is not a request; a client that sends a response is told it \
                   sends requests",
            next_actions: &["send a request with an id and a method"],
        },
        CodeEntry {
            code: ErrorCode::ProtocolUnknownAgent,
            hint: "`session.create` named an agent this build does not declare; the detail \
                   names the agent and the roles this build knows",
            next_actions: &["name one of the agents the detail lists"],
        },
        CodeEntry {
            code: ErrorCode::ProtocolUnknownField,
            hint: "the message carried a field the protocol does not define; the detail names \
                   the field and whether it was in the envelope or in `params`",
            next_actions: &["remove the field the detail names"],
        },
        CodeEntry {
            code: ErrorCode::ProtocolUnknownMethod,
            hint: "the method is not one this daemon serves; the detail names the one that \
                   was sent",
            next_actions: &["use a method the daemon serves"],
        },
        CodeEntry {
            code: ErrorCode::ProtocolInvalidParams,
            hint: "the params do not fit the method's schema; the detail quotes the violation, \
                   not the schema",
            next_actions: &["fix the parameter the detail names"],
        },
        CodeEntry {
            code: ErrorCode::ProtocolVersionMismatch,
            hint: "the client and the daemon speak different protocol versions; the detail \
                   names both",
            next_actions: &["use a client that speaks the daemon's version"],
        },
        CodeEntry {
            code: ErrorCode::ProtocolHandshakeRequired,
            hint: "the client called a method before `hello`",
            next_actions: &["send `hello` first"],
        },
        CodeEntry {
            code: ErrorCode::ProtocolUnsupportedMethod,
            hint: "the method is in the protocol and this daemon does not implement it yet; \
                   the detail names it",
            next_actions: &["use a method the daemon implements"],
        },
        CodeEntry {
            code: ErrorCode::ProtocolUnknownSession,
            hint: "the session id is not one this daemon holds; the detail names it",
            next_actions: &["call `session.list` for the live sessions"],
        },
    ];

    /// The row for one code.
    #[must_use]
    pub fn entry(code: ErrorCode) -> &'static CodeEntry {
        let position = ErrorCode::ALL.iter().position(|known| *known == code);
        position
            .and_then(|position| Self::ENTRIES.get(position))
            .unwrap_or(&UNCATALOGUED)
    }

    /// The row for a spelling, when the spelling is a code.
    ///
    /// The REPL and the event log both hold spellings rather than variants, so the
    /// lookup is a code path and not a convenience: it is the one place a string
    /// becomes a row, and a string that names nothing answers `None`.
    #[must_use]
    pub fn lookup(spelling: &str) -> Option<&'static CodeEntry> {
        ErrorCode::parse(spelling).map(Self::entry)
    }

    /// The rows filed under one category, in `docs/errors.md` order.
    pub fn in_category(category: Category) -> impl Iterator<Item = &'static CodeEntry> {
        Self::ENTRIES
            .iter()
            .filter(move |entry| entry.code.category() == category)
    }

    /// How many codes the catalogue covers.
    #[must_use]
    pub const fn len() -> usize {
        Self::ENTRIES.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_code_has_a_hint() {
        // The item's evidence, as a test. A code with no hint is a code the model
        // can only guess about, which is the failure this whole crate is against.
        for code in ErrorCode::ALL {
            let entry = Catalog::entry(code);
            assert_eq!(entry.code, code, "`{code}` answered with another row");
            assert!(
                !core::ptr::eq(entry, &raw const UNCATALOGUED),
                "`{code}` has no catalogue row"
            );
            assert!(!entry.hint.is_empty(), "`{code}` has no hint");
            assert!(
                entry.hint.is_ascii(),
                "`{code}`'s hint is not ASCII: {}",
                entry.hint
            );
            assert!(
                entry.hint.len() <= 240,
                "`{code}`'s hint is {} characters; docs/errors.md caps a sentence at 240",
                entry.hint.len()
            );
        }
    }

    #[test]
    fn every_code_has_a_next_action() {
        // A hint says what went wrong; a next action says what to do. A refusal
        // with only the first one is the "denied" the document's rule 3 rejects.
        for code in ErrorCode::ALL {
            let entry = Catalog::entry(code);
            assert!(
                !entry.next_actions.is_empty(),
                "`{code}` says what failed and not what to do"
            );
            for action in entry.next_actions {
                assert!(!action.is_empty(), "`{code}` has an empty next action");
                assert!(
                    action.is_ascii(),
                    "`{code}`'s next action is not ASCII: {action}"
                );
            }
        }
    }

    #[test]
    fn the_table_is_in_all_order_and_complete() {
        // `Catalog::entry` maps a code to a row by position, so the order is
        // load-bearing. This is the test that keeps it honest.
        assert_eq!(Catalog::len(), ErrorCode::ALL.len());
        for (position, code) in ErrorCode::ALL.iter().enumerate() {
            assert_eq!(
                Catalog::ENTRIES[position].code,
                *code,
                "row {position} is `{}` and should be `{code}`",
                Catalog::ENTRIES[position].code
            );
        }
    }

    #[test]
    fn a_spelling_that_is_not_a_code_has_no_row() {
        assert!(Catalog::lookup("tool.unknown").is_some());
        assert!(Catalog::lookup("tool.unknownish").is_none());
        assert!(Catalog::lookup("").is_none());
    }

    #[test]
    fn every_category_answers_its_own_rows() {
        let total: usize = Category::ALL
            .iter()
            .map(|category| Catalog::in_category(*category).count())
            .sum();
        assert_eq!(total, Catalog::len());
        for category in Category::ALL {
            for entry in Catalog::in_category(category) {
                assert_eq!(entry.code.category(), category);
            }
        }
    }
}
