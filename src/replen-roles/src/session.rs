//! A session's main agent, and the workflow that follows from it.
//!
//! # The workflow is not mandatory
//!
//! The harness has a workflow: a plan agent authors a board, an orchestrator
//! moves items on it, an implementer works one item, a reviewer returns a
//! verdict, and a coordinator merges. **None of that is required to use the
//! harness.** A person who wants a function renamed should be able to say "you
//! are the implementer, change this" and watch it happen, with no board, no
//! item, no review and no merge.
//!
//! [`Session`] is where that difference lives, and it is derived rather than
//! configured. The workflow is a function of the authority the main agent was
//! built with: a role that may compose plan content has a board, and a role that
//! may not has a task. There is no flag, no setting and no second table, so a
//! session cannot be told it has a board it has no way to write to.
//!
//! # Why the board is a capability and not a field
//!
//! `plan.write` is the capability that puts an item on a board, so a session
//! whose main agent does not hold it has no board to put one on. That is why
//! [`Workflow::Task`] carries nothing: there is no board for a caller to ask
//! for, and no `board()` accessor that would have to answer `None`. "Nothing
//! asks for a work item" is a property of the type rather than a promise in a
//! prompt, which is the same argument `tests/no_write_door.rs` makes about the
//! reviewer's write path.
//!
//! # What this is not
//!
//! A session is not a run. The turn loop is `replen-agent`'s, the kernel is
//! `replen-kernel`'s and the event log is `replen-store`'s; all three apply to a
//! session with a task exactly as they apply to one with a board, and none of
//! them knows which it is running. What is here is the declaration side: which
//! role a person talks to, and what that role's session is for.

use crate::replen_roles::capability::WriteCapability;
use crate::replen_roles::error::RoleError;
use crate::replen_roles::grant::{Admitted, Authority, Refusal};
use crate::replen_roles::role::{Invocation, MainAgent, Role, RoleId, RoleRecord};

/// A session: the role a person talks to, and the workflow that role implies.
///
/// Built by [`Session::of`], which refuses a role its declaration does not allow
/// to be a session's agent. There is no setter for the workflow and no way to
/// give a task session a board: the two are derived from the same declaration
/// that fixed the role's authority.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Session {
    main: MainAgent,
    workflow: Workflow,
}

impl Session {
    /// The session whose main agent is `id`.
    ///
    /// # Errors
    ///
    /// [`RoleError`] from [`Role::of`], and [`RoleError::WrongInvocation`] when
    /// the role is subagent-only: a run nobody can talk to is not a session. The
    /// refusal names the role, the reason, and the roles that can be a session.
    pub fn of(id: RoleId) -> Result<Self, RoleError> {
        let main = Role::of(id)?.as_main_agent()?;
        let workflow = workflow_of(main.role());
        Ok(Self { main, workflow })
    }

    /// The role the person talks to, with its authority and prompt unchanged.
    #[must_use]
    pub const fn main(&self) -> &Role {
        self.main.role()
    }

    /// The mode the main agent declares, read from the role rather than assumed.
    ///
    /// It is the declaration, not the site: the implementer declares
    /// [`Invocation::Both`] and is running as the session, which is one of the
    /// two sites its declaration allows.
    #[must_use]
    pub const fn invocation(&self) -> Invocation {
        self.main.role().invocation()
    }

    /// What this session is for.
    #[must_use]
    pub const fn workflow(&self) -> Workflow {
        self.workflow
    }

    /// What the session may reach, through the one door a call comes through.
    ///
    /// # Errors
    ///
    /// [`Refusal`] exactly as [`Role::admit`] returns it, including the
    /// reviewer's [`Refusal::ReadOnly`].
    pub fn admit(&self, name: &str) -> Result<Admitted, Refusal> {
        self.main.admit(name)
    }

    /// What a run records about the role it ran under.
    #[must_use]
    pub fn record(&self) -> RoleRecord {
        self.main.role().record()
    }
}

/// What a session's main agent is for.
///
/// Two values, and the second carries nothing on purpose. A task session has no
/// board, no item and no id to ask for, because a caller cannot ask for what the
/// type does not hold.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Workflow {
    /// A board: the main agent composes the plan, and items move through it.
    ///
    /// The board itself is [`crate::replen_roles::Board::composed`], built from the plan agent's
    /// answer. Moving an item is the orchestrator's, which is why that role is
    /// subagent-only: it is dispatched against a board another agent is driving.
    Board,
    /// A task: the main agent does the request it was given and reports.
    ///
    /// There is no work item. The request is the whole brief, and the report is
    /// the answer.
    Task,
}

/// The workflow a role's session has, read from its authority.
///
/// The board is the `plan.write` capability: a role that cannot compose plan
/// content has no board to compose onto. That is a property of the grant, not of
/// the role's name, so this function never looks at an id.
fn workflow_of(role: &Role) -> Workflow {
    let composes_plan = match role.authority() {
        Authority::ReadOnly(_) => false,
        Authority::Writing(grant) => grant.write(&WriteCapability::PlanWrite).is_ok(),
    };
    if composes_plan {
        Workflow::Board
    } else {
        Workflow::Task
    }
}
