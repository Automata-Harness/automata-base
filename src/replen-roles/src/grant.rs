//! What a role was granted, and the proof a call was inside it.
//!
//! # Two grant types, and no conversion between them
//!
//! [`ReadOnlyGrant`] holds a read set and a run set. It has no write set, no
//! `write` method and no constructor that takes a
//! [`WriteCapability`], so there is no expression that puts a write into one:
//!
//! ```compile_fail,E0271
//! use replen_base::replen_roles::{ReadOnlyGrant, WriteCapability};
//!
//! // `new` takes reads and runs. A write is neither, so this does not compile -
//! // which is why a reviewer's grant cannot be widened by a later edit.
//! let grant = ReadOnlyGrant::new(vec![WriteCapability::FsWrite], vec![]);
//! # let _ = grant;
//! ```
//!
//! [`Grant`] is a [`ReadOnlyGrant`] plus a write set plus the
//! [`WriteScope`] those writes reach. It is the only type with a `write` door,
//! so a dispatcher holding a read-only grant cannot even name the call it would
//! make to write.
//!
//! # Where that claim is enforced
//!
//! A doctest can only call a name its author thought of, so the doctests above
//! pin the constructor and the missing conversion, not the method set. The set
//! is pinned by `tests/no_write_door.rs`, which reads this file: it fails if
//! `impl ReadOnlyGrant` names a sixth method, whatever that method is called
//! and whatever it returns, and it fails if any function in `src/` other than
//! [`Grant::write`] can mint an [`Admitted`] from a [`WriteCapability`]. A
//! reviewer added exactly that door to this type and thirty-seven tests stayed
//! green; the scan is what makes the absence falsifiable.
//!
//! # [`Admitted`] is the proof
//!
//! A tool runner takes an [`Admitted`] and not a name. Its field is private and
//! its only constructor is private, so nothing outside this crate can make one:
//! "this call was granted" is a value that cannot be forged, which is the same
//! shape `replen-labels` used for `Assignment` and `replen-permissions` used for
//! `Containment`.
//!
//! # The name door, and why it is not the boundary
//!
//! A model asks by name, so [`Role::admit`](crate::replen_roles::Role::admit) takes a string
//! and [`Refusal::UnknownCapability`] is what an unknown one gets. That refusal
//! is an explanation for the model. The boundary is underneath it: the grant a
//! read-only role holds has no write set for a write name to be found in.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::replen_roles::capability::{Capability, ReadCapability, RunCapability, WriteCapability};

/// How far a writing role's writes reach.
///
/// There is no `None` variant. A role that may not write has no [`Grant`] at
/// all - it holds a [`ReadOnlyGrant`] - so "may not write" is a type rather than
/// a value somebody could set back to `OwnWorktree`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WriteScope {
    /// Its own worktree, and nowhere else.
    OwnWorktree,
    /// The plan's content.
    PlanContent,
    /// A plan step's state, and a work item's state.
    ItemState,
}

impl WriteScope {
    /// The word a run record and a refusal use.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OwnWorktree => "own-worktree",
            Self::PlanContent => "plan-content",
            Self::ItemState => "item-state",
        }
    }

    /// Whether this scope covers a write capability.
    ///
    /// The scope is enforced by the sandbox path and the broker at run time;
    /// this is the table a test holds the role definitions to, so an
    /// implementer scoped to its worktree cannot be handed `plan.write` by a
    /// later edit without the test going red.
    #[must_use]
    pub const fn admits(self, capability: WriteCapability) -> bool {
        match self {
            Self::OwnWorktree => matches!(
                capability,
                WriteCapability::FsWrite
                    | WriteCapability::FsEdit
                    | WriteCapability::FsDelete
                    | WriteCapability::FsMove
                    | WriteCapability::GitWrite
            ),
            Self::PlanContent => matches!(capability, WriteCapability::PlanWrite),
            Self::ItemState => matches!(
                capability,
                WriteCapability::PlanTransition | WriteCapability::ItemTransition
            ),
        }
    }
}

impl core::fmt::Display for WriteScope {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Why a call was not granted.
///
/// Every variant carries what the model needs to try something else, and a
/// stable [`Refusal::code`] so a report, a log line and a test agree on what
/// happened without matching on prose.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Refusal {
    /// No capability carries that name.
    UnknownCapability {
        /// The name the model asked for.
        name: String,
    },
    /// The capability exists and this role does not hold it.
    NotGranted {
        /// The capability it asked for.
        capability: Capability,
    },
    /// The role may not write anything, anywhere, so no write can be granted.
    ReadOnly {
        /// The write it asked for.
        capability: WriteCapability,
    },
    /// The role may write, but not that, in the scope it runs under.
    OutOfScope {
        /// The write it asked for.
        capability: WriteCapability,
        /// The scope the grant carries.
        scope: WriteScope,
    },
}

impl Refusal {
    /// The dotted name a caller branches on.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::UnknownCapability { .. } => "role.unknown_capability",
            Self::NotGranted { .. } => "role.not_granted",
            Self::ReadOnly { .. } => "role.read_only",
            Self::OutOfScope { .. } => "role.out_of_scope",
        }
    }

    /// What the model is told, and what to do instead.
    #[must_use]
    pub fn message(&self) -> String {
        match self {
            Self::UnknownCapability { name } => format!(
                "no capability is named `{name}`; a capability is `namespace.member` and the \
                 vocabulary is closed"
            ),
            Self::NotGranted { capability } => format!(
                "`{capability}` is not in this role's allowlist; the run was built without it and \
                 no call can add it"
            ),
            Self::ReadOnly { capability } => format!(
                "this role is read-only and `{capability}` writes; report what should change \
                 instead of changing it"
            ),
            Self::OutOfScope { capability, scope } => {
                format!("`{capability}` is outside the `{scope}` scope this role runs under")
            }
        }
    }

    /// The tool result text: a typed error the model can read and act on.
    #[must_use]
    pub fn as_tool_result(&self) -> String {
        serde_json::json!({
            "error": {
                "code": self.code(),
                "message": self.message(),
            }
        })
        .to_string()
    }
}

impl core::fmt::Display for Refusal {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(formatter, "{}: {}", self.code(), self.message())
    }
}

impl std::error::Error for Refusal {}

/// Proof that a call was inside the role's grant.
///
/// Handed to whatever runs the call. Its field is private and so is its
/// constructor, so a tool cannot be reached without the grant having answered
/// first.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Admitted {
    capability: Capability,
}

impl Admitted {
    /// Only the grants below can mint one.
    const fn new(capability: Capability) -> Self {
        Self { capability }
    }

    /// What was granted.
    #[must_use]
    pub const fn capability(&self) -> Capability {
        self.capability
    }

    /// The name the granted call is dispatched under.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        self.capability.name()
    }
}

/// The doors of a role that may not write: reads and runs, and no third set.
///
/// Built by [`ReadOnlyGrant::new`], which takes a read set and a run set. There
/// is no method, no field and no conversion that can add a write, which is what
/// makes "the reviewer never writes" a property of the type.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct ReadOnlyGrant {
    read: BTreeSet<ReadCapability>,
    run: BTreeSet<RunCapability>,
}

impl ReadOnlyGrant {
    /// A grant holding exactly these reads and runs.
    #[must_use]
    pub fn new(
        read: impl IntoIterator<Item = ReadCapability>,
        run: impl IntoIterator<Item = RunCapability>,
    ) -> Self {
        Self {
            read: read.into_iter().collect(),
            run: run.into_iter().collect(),
        }
    }

    /// The read door. `None` when the grant does not hold it.
    #[must_use]
    pub fn read(&self, capability: &ReadCapability) -> Option<Admitted> {
        self.read
            .contains(capability)
            .then(|| Admitted::new(Capability::Read(*capability)))
    }

    /// The run door. `None` when the grant does not hold it.
    #[must_use]
    pub fn run(&self, capability: &RunCapability) -> Option<Admitted> {
        self.run
            .contains(capability)
            .then(|| Admitted::new(Capability::Run(*capability)))
    }

    /// The reads held, for a report.
    #[must_use]
    pub fn reads(&self) -> Vec<ReadCapability> {
        self.read.iter().copied().collect()
    }

    /// The runs held, for a report.
    #[must_use]
    pub fn runs(&self) -> Vec<RunCapability> {
        self.run.iter().copied().collect()
    }
}

/// The doors of a role that may write.
///
/// A [`ReadOnlyGrant`] plus a write set plus the [`WriteScope`] the writes
/// reach. [`Grant::write`] is the only write door in this crate, and it exists
/// on this type alone.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Grant {
    reads: ReadOnlyGrant,
    scope: WriteScope,
    write: BTreeSet<WriteCapability>,
}

impl Grant {
    /// A grant holding exactly these reads, runs and writes, in that scope.
    #[must_use]
    pub fn new(
        scope: WriteScope,
        read: impl IntoIterator<Item = ReadCapability>,
        run: impl IntoIterator<Item = RunCapability>,
        write: impl IntoIterator<Item = WriteCapability>,
    ) -> Self {
        Self {
            reads: ReadOnlyGrant::new(read, run),
            scope,
            write: write.into_iter().collect(),
        }
    }

    /// The read and run half, which is the same type a read-only role holds.
    #[must_use]
    pub const fn reads(&self) -> &ReadOnlyGrant {
        &self.reads
    }

    /// How far the writes reach.
    #[must_use]
    pub const fn scope(&self) -> WriteScope {
        self.scope
    }

    /// The write door.
    ///
    /// # Errors
    ///
    /// [`Refusal::NotGranted`] when the write is not held, and
    /// [`Refusal::OutOfScope`] when it is held but the scope does not cover it.
    /// The second cannot happen for the role definitions this crate ships - a
    /// test holds them to [`WriteScope::admits`] - and it is refused rather than
    /// trusted so a drifted definition fails closed.
    pub fn write(&self, capability: &WriteCapability) -> Result<Admitted, Refusal> {
        if !self.write.contains(capability) {
            return Err(Refusal::NotGranted {
                capability: Capability::Write(*capability),
            });
        }
        if !self.scope.admits(*capability) {
            return Err(Refusal::OutOfScope {
                capability: *capability,
                scope: self.scope,
            });
        }
        Ok(Admitted::new(Capability::Write(*capability)))
    }

    /// The writes held, for a report.
    #[must_use]
    pub fn writes(&self) -> Vec<WriteCapability> {
        self.write.iter().copied().collect()
    }
}

/// What a role's run is built with: one of the two grant types.
///
/// The enum exists so a caller that holds a [`Role`](crate::replen_roles::Role) must say what
/// it does with each arm, and the read-only arm has no write door to call. There
/// is no `From<ReadOnlyGrant> for Grant` and no `Grant::from_read_only`, so a
/// read-only role cannot become a writing one.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Authority {
    /// The role may not write, anywhere.
    ReadOnly(ReadOnlyGrant),
    /// The role may write, inside the scope the grant carries.
    Writing(Grant),
}

impl Authority {
    /// The read and run half, whichever arm this is.
    #[must_use]
    pub const fn reads(&self) -> &ReadOnlyGrant {
        match self {
            Self::ReadOnly(grant) => grant,
            Self::Writing(grant) => grant.reads(),
        }
    }

    /// How far the writes reach, or `None` when the role may not write.
    ///
    /// `None` is the read-only arm, and it is not a value a caller can set: a
    /// role's scope is a property of the grant it was built with.
    #[must_use]
    pub const fn write_scope(&self) -> Option<WriteScope> {
        match self {
            Self::ReadOnly(_) => None,
            Self::Writing(grant) => Some(grant.scope()),
        }
    }

    /// Whether the role may not write.
    #[must_use]
    pub const fn is_read_only(&self) -> bool {
        matches!(self, Self::ReadOnly(_))
    }
}

/// The improver's grant: read and list, and nothing that runs.
///
/// The improvement loop is four roles and this is the second one. The improver
/// reads the defect ledger, the training split, the current prompts and skills
/// and the workspace configuration, and it proposes a change. It cannot run the
/// frozen set and it cannot run a process or a skill: a proposed skill module is
/// arbitrary Python, and a `skill.call` in this grant would hand that Python a
/// process before the broker saw its first `ai.fs` call. The grant holds no
/// write and no run door at all, so the execution path has nothing to admit.
///
/// The path half of the same role is `crate::replen_permissions::improver::policy`:
/// the capabilities say what the improver may ask for, and the broker policy
/// says which files those reads may name.
///
/// The method set is the one [`ReadOnlyGrant`] already ships, and
/// `tests/no_write_door.rs` holds it to five: there is no new door here, only a
/// named value.
#[must_use]
pub fn improver() -> ReadOnlyGrant {
    ReadOnlyGrant::new([ReadCapability::FsRead, ReadCapability::FsList], [])
}

#[cfg(test)]
mod tests {
    use super::{Grant, ReadOnlyGrant, Refusal, WriteScope};
    use crate::replen_roles::capability::{
        Capability, ReadCapability, RunCapability, WriteCapability,
    };

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    fn reviewer_grant() -> ReadOnlyGrant {
        ReadOnlyGrant::new(
            [ReadCapability::FsRead, ReadCapability::GitRead],
            [RunCapability::ProcExec],
        )
    }

    #[test]
    fn a_read_only_grant_answers_the_doors_it_holds() -> Fallible {
        let grant = reviewer_grant();
        assert_eq!(
            grant.read(&ReadCapability::FsRead).map(|a| a.name()),
            Some("fs.read")
        );
        assert!(grant.read(&ReadCapability::PlanRead).is_none());
        assert_eq!(
            grant.run(&RunCapability::ProcExec).map(|a| a.name()),
            Some("proc.exec")
        );
        assert!(grant.run(&RunCapability::SkillCall).is_none());
        Ok(())
    }

    #[test]
    fn a_writing_grant_refuses_a_write_it_does_not_hold() {
        let grant = Grant::new(
            WriteScope::OwnWorktree,
            [ReadCapability::FsRead],
            [],
            [WriteCapability::FsWrite],
        );
        assert_eq!(
            grant.write(&WriteCapability::FsWrite).map(|a| a.name()),
            Ok("fs.write")
        );
        assert!(matches!(
            grant.write(&WriteCapability::FsDelete),
            Err(Refusal::NotGranted { .. })
        ));
    }

    #[test]
    fn a_write_outside_the_scope_is_refused_rather_than_trusted() {
        // A drifted definition: the plan's write held by a worktree-scoped
        // grant. The scope refuses it, so the definition fails closed.
        let grant = Grant::new(
            WriteScope::OwnWorktree,
            [],
            [],
            [WriteCapability::PlanWrite],
        );
        assert!(matches!(
            grant.write(&WriteCapability::PlanWrite),
            Err(Refusal::OutOfScope { .. })
        ));
    }

    #[test]
    fn every_write_belongs_to_exactly_one_scope() -> Fallible {
        for capability in WriteCapability::ALL {
            let scopes: Vec<WriteScope> = [
                WriteScope::OwnWorktree,
                WriteScope::PlanContent,
                WriteScope::ItemState,
            ]
            .into_iter()
            .filter(|scope| scope.admits(*capability))
            .collect();
            assert_eq!(scopes.len(), 1, "{capability} is admitted by {scopes:?}");
        }
        Ok(())
    }

    #[test]
    fn a_refusal_carries_a_code_and_a_message() {
        let refusals = [
            Refusal::UnknownCapability {
                name: String::from("fs.chmod"),
            },
            Refusal::NotGranted {
                capability: Capability::Read(ReadCapability::PlanRead),
            },
            Refusal::ReadOnly {
                capability: WriteCapability::FsWrite,
            },
            Refusal::OutOfScope {
                capability: WriteCapability::PlanWrite,
                scope: WriteScope::OwnWorktree,
            },
        ];
        for refusal in refusals {
            assert!(refusal.code().starts_with("role."));
            assert_ne!(refusal.message(), "");
            assert!(refusal.as_tool_result().contains(refusal.code()));
        }
    }
}
