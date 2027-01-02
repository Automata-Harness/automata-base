//! Role authority, allowlists and output schemas.
//!
//! A role is a bundle: a system prompt, a tool allowlist, an output schema, and
//! the authority it runs under. `SPEC.md` section 10 gives four of them, and
//! `A6.18` adds the mentor beside them; the difference between them is what
//! each may *reach*, not what each was told.
//!
//! # The wall, stated exactly
//!
//! The reviewer never writes, and a plan agent never edits code. Those are not
//! instructions a prompt asks a model to follow. They are properties of the
//! types:
//!
//! - [`Role::of`] takes a [`RoleId`] and nothing else. What a role may reach is
//!   one `match` in `crate::replen_roles::role::authority_of`, so there is no configuration
//!   key, no role file and no field that widens an allowlist. A role cannot
//!   escalate: there is nothing to escalate.
//! - A read-only role holds an [`Authority::ReadOnly`], whose grant is a
//!   `ReadOnlyGrant`. That type has a read set and a run set, no write set, no
//!   `write` method, and no constructor that takes a [`WriteCapability`]. The
//!   write path is *absent*, not denied, and the write door
//!   ([`Grant::write`]) exists on the writing type alone. `tests/no_write_door.rs`
//!   holds the crate to it: it reads `src/` and fails if a sixth method appears
//!   on that type, or if a second function anywhere can turn a write capability
//!   into an [`Admitted`].
//! - [`Role::admit`] is the one door a call comes through, and it returns an
//!   [`Admitted`] whose field is private. A tool runner takes the proof, not the
//!   name, so nothing can be dispatched without the grant having answered.
//!
//! The string door still refuses a write *by name*, with [`Refusal::ReadOnly`].
//! That refusal is an explanation for the model, not the boundary - the same
//! distinction `replen-labels` draws between `ModelChoice::parse` and the type that
//! cannot hold a facet. Deleting the refusal would leave the reviewer unable to
//! write; deleting the type would leave the refusal holding a wall on its own.
//!
//! ```compile_fail,E0271
//! use replen_base::replen_roles::{ReadOnlyGrant, WriteCapability};
//!
//! // The reviewer's grant type cannot hold a write, so a later edit cannot add
//! // one to it.
//! let grant = ReadOnlyGrant::new(vec![WriteCapability::FsWrite], vec![]);
//! # let _ = grant;
//! ```
//!
//! ```compile_fail,E0599
//! use replen_base::replen_roles::{Grant, ReadOnlyGrant, WriteScope};
//!
//! // There is no conversion from a read-only grant to a writing one.
//! let read_only = ReadOnlyGrant::new(vec![], vec![]);
//! let writing = Grant::from_read_only(read_only, WriteScope::OwnWorktree);
//! # let _ = writing;
//! ```
//!
//! # An output schema is enforced, not suggested
//!
//! Each role carries a JSON Schema ([`OutputSchema`]), and the only way to
//! obtain a [`Validated`] report is [`OutputSchema::validate`]. A consumer that
//! applies an answer takes a [`Validated`], so an unchecked report cannot reach
//! it. The schema itself is checked when it is read: a keyword this crate does
//! not implement is a load failure naming the keyword, rather than a constraint
//! that quietly stops being enforced.
//!
//! **The implementer's report is checked before it leaves this crate.** The
//! loop in [`implementer`] builds the report from its own record, validates it
//! against the implementer's schema, and [`Implementer::finish`] is the only way
//! to obtain a [`Report`]. `replen-questions` has taken the other half:
//! `WorkerReport::from_validated` takes a [`Validated`] and nothing else, so a
//! malformed worker report cannot reach that crate either. What neither does
//! yet is *apply* an answer from a checked report: the coordinator still reads
//! the implementer's report itself, in `scripts/coord/dispatch.py`.
//!
//! # The roles
//!
//! | Role | invocation | writes | asks the user | output |
//! |---|---|---|---|---|
//! | Plan | `Main` | `plan.write` | yes | the steps of a milestone |
//! | Orchestrator | `Subagent` | `plan.transition`, `item.transition` | yes | the next wave |
//! | Implementer | `Both` | files and git, own worktree | no | the implementer's report |
//! | Reviewer | `Both` | **nothing** | no | a verdict and its findings |
//! | Mentor | `Both` | **nothing** | yes | claims with their evidence and confidence |
//!
//! `plan.write`, `plan.transition` and `item.transition` are human-only in
//! `docs/permissions.md`: a role composes one and a human performs it. A role's
//! grant is the dispatcher's ceiling, and the broker's refusal is a second gate
//! in series - neither widens the other.
//!
//! # The plan agent is optional, and that is a type
//!
//! Where a role may be invoked ([`Invocation`]) is the third thing a role
//! declares, beside its prompt and its authority, and it is read from the role
//! rather than matched on its name. [`Role::as_main_agent`] refuses a
//! subagent-only role as the session's agent and [`Role::as_subagent`] refuses a
//! main-agent-only one as a delegate, both by name and both naming the roles
//! that can.
//!
//! [`Session::of`] is what that buys: a session whose main agent is the
//! implementer is a [`Workflow::Task`] - one request, done and reported - with
//! no board and no work item anywhere in reach, because the board is the
//! `plan.write` capability and that role does not hold it. The turn loop, the
//! kernel, the permissions and the budget apply to that session exactly as they
//! apply to a planned one; what is absent is the workflow.
//!
//! # The reviewer loop
//!
//! `reviewer` turns the reviewer's sentence in `SPEC.md` section 10 into a
//! typed loop: a `reviewer::Contract` (the item's obligations), a
//! `reviewer::Commit` (the frozen tree, and not the implementer's
//! [`RunCommit`]) and a `reviewer::Record` (the design record) go in; the
//! contract's acceptance commands are rerun through a
//! `reviewer::Checkout`, the checklist is answered, and a
//! `reviewer::Verdict` comes out - pass with attestations, or fail with the
//! blocking findings. The loop has no write method, no merge and no board
//! transition; the process runner and the diff reader are the runtime's, and
//! `A6.5`'s frozen checkout is the tree they read. `reviewer::ReviewRecord`
//! is where the verdict leaves the loop: the role record, the frozen commit,
//! and the answer projected into the reviewer's schema, validated before it
//! exists.
//!
//! # What is not here
//!
//! The prompt text is in this crate's `prompts/`, embedded by [`prompt`] with its version and
//! fingerprint; a run is meant to record both through [`Role::record`]. The
//! broker is `replen-permissions`' and the sandbox is `replen-sandbox`'s: this crate
//! says what a run may reach, and those two are what make reaching it impossible
//! from outside. The census does not declare either as a dependency here, and a
//! data crate that reached for the broker would invert the layering.
//!
//! **A run's effects are admitted one at a time.** [`Implementer::step`] admits
//! every step through [`Role::admit`] before the [`Worker`] sees it, and
//! [`Implementer::record`] is the role record an event log writes for the run.
//! The same two calls are made where a run starts and where it is judged:
//! `replen-delegates` admits `agent.spawn` and records the child's role, and
//! `reviewer` admits each read and records its own. What remains outside this
//! crate is the rest of the run builder (`A6.5`): this crate says what a step
//! may reach, and `replen-delegates` starts the process that performs it.

#![deny(missing_docs)]

pub mod board;
pub mod capability;
pub mod error;
pub mod grant;
pub mod graph;
pub mod implementer;
pub mod prompt;
pub mod research;
pub mod role;
pub mod schema;
pub mod session;

/// The board's scope language, written once for the two mirrors.
///
/// `scripts/coord/dispatch.py`'s `glob_matches` is the authority the merge
/// check uses. The implementer's `in_scope` and the reviewer's
/// `reviewer::Scope` each need that same answer, and H8.139 found that two
/// copies of the rule had drifted: both cut a trailing `/**` off and compared
/// the rest as a literal prefix, so a wildcard before the `/**` matched
/// nothing. They call this one function now, so a third copy cannot answer
/// differently.
pub(crate) mod scope_language {
    /// Whether `path`, repository-relative, is inside `pattern`.
    ///
    /// The shape is the board's: a directory tree (`crates/x/**`), a wildcard
    /// in the last segment (`src/fs*.rs`), a bare name that matches at any
    /// depth, or an exact path. The part before a trailing `/**` is itself a
    /// glob, matched against every ancestor directory of the path and the path
    /// itself, which is what lets `crates/*/src/**` reach
    /// `crates/replen-cli/src/selection.rs`. `*` crosses `/` and `?` is one
    /// byte, as in Python's `fnmatchcase`; `[...]` is not part of this
    /// language and matches literally.
    pub fn matches(pattern: &str, path: &str) -> bool {
        let pattern = pattern.trim_end_matches('/');
        if let Some(head) = pattern.strip_suffix("/**") {
            return ancestors(path).any(|ancestor| wildcard(head.as_bytes(), ancestor.as_bytes()));
        }
        if !pattern.contains('/') && !pattern.contains(['*', '?', '[']) {
            return path.rsplit('/').next() == Some(pattern);
        }
        wildcard(pattern.as_bytes(), path.as_bytes())
    }

    /// Every directory prefix of `path`, with `path` itself last.
    ///
    /// `crates/a/src/x.rs` yields `crates`, `crates/a`, `crates/a/src` and
    /// `crates/a/src/x.rs`. The whole path is included so `crates/x/**`
    /// matches the directory `crates/x` itself, not only the files under it.
    fn ancestors(path: &str) -> impl Iterator<Item = &str> {
        path.match_indices('/')
            .map(move |(index, _)| &path[..index])
            .chain(std::iter::once(path))
    }

    /// Match `*` and `?` against the whole text, with `*` crossing `/`.
    ///
    /// The classic iterative matcher: one backtrack point for the last `*`, no
    /// recursion, no allocation. `*` crosses `/` because Python's
    /// `fnmatchcase`, which the board uses, does the same.
    const fn wildcard(pattern: &[u8], text: &[u8]) -> bool {
        let (mut p, mut t) = (0, 0);
        let mut star: Option<usize> = None;
        let mut resume = 0;
        while t < text.len() {
            if p < pattern.len() && (pattern[p] == b'?' || pattern[p] == text[t]) {
                p += 1;
                t += 1;
            } else if p < pattern.len() && pattern[p] == b'*' {
                star = Some(p);
                p += 1;
                resume = t;
            } else if let Some(index) = star {
                p = index + 1;
                resume += 1;
                t = resume;
            } else {
                return false;
            }
        }
        while p < pattern.len() && pattern[p] == b'*' {
            p += 1;
        }
        p == pattern.len()
    }
}

pub use board::{Board, Item};
pub use capability::{Capability, ReadCapability, RunCapability, WriteCapability};
pub use error::RoleError;
pub use grant::{Admitted, Authority, Grant, ReadOnlyGrant, Refusal, WriteScope, improver};
pub use graph::{Edge as GraphEdge, EdgeKind as GraphEdgeKind, Node, NodeId, NodeKind, RoleGraph};
pub use implementer::{
    Ceiling, Closing, ClosingAnswer, Declined, Evidence, Implementer, LoopError, Outcome, Report,
    RunCommit, Step, Task, Worker, WorkerError,
};
pub use prompt::Prompt;
pub use role::{Invocation, MainAgent, PLAN_KINDS, Role, RoleId, RoleRecord, Subagent};
pub use schema::{KEYWORDS, OutputSchema, SchemaError, Validated};
pub use session::{Session, Workflow};

#[cfg(test)]
mod tests {
    use super::{
        Capability, Refusal, Role, RoleId, RoleRecord, SchemaError, Validated, WriteCapability,
    };

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    /// The two roles the minimal harness ships.
    #[test]
    fn the_crate_ships_plan_and_build_only() -> Fallible {
        let roles = Role::all()?;
        let ids: Vec<RoleId> = roles.iter().map(Role::id).collect();
        assert_eq!(ids, vec![RoleId::Plan, RoleId::Implementer]);
        assert!(RoleId::parse("reviewer").is_err());
        assert!(RoleId::parse("mentor").is_err());
        assert!(RoleId::parse("orchestrator").is_err());
        Ok(())
    }

    #[test]
    fn the_wall_and_the_output_schemas_are_reachable_from_the_public_surface() -> Fallible {
        let plan = Role::of(RoleId::Plan)?;
        let refusal = plan.admit(WriteCapability::FsWrite.name());
        let Err(refusal) = refusal else {
            return Err("the plan agent accepted a filesystem write".into());
        };
        assert_eq!(refusal.code(), "role.not_granted");
        let error: Result<Validated, SchemaError> = plan.validate_output(&serde_json::json!({}));
        assert!(error.is_err());
        let record: RoleRecord = plan.record();
        assert_eq!(record.role, RoleId::Plan);
        assert!(record.prompt_version >= 1);
        assert!(matches!(
            Capability::parse("fs.chmod"),
            Err(Refusal::UnknownCapability { .. })
        ));
        Ok(())
    }
}
