//! The capability vocabulary: three closed halves, and the name that reaches
//! one.
//!
//! A role is not described by prose. It is described by the capabilities its run
//! can reach, and the vocabulary here is the whole of what "reach" can mean.
//! There are three halves, and the split is the point:
//!
//! | half | what it does | examples |
//! |---|---|---|
//! | [`ReadCapability`] | reads, and changes nothing | `fs.read`, `knowledge.read`, `research.read` |
//! | [`WriteCapability`] | changes a durable artifact | `fs.write`, `git.write`, `plan.write` |
//! | [`RunCapability`] | runs something, and what that something changes is its own business | `proc.exec`, `gate.run`, `skill.call` |
//!
//! One read leaves the machine: [`ReadCapability::Research`] asks Crossref,
//! `OpenAlex` and arXiv a question. It is a read because it changes nothing and
//! returns what the source said, and it is *not* folded into `knowledge.read`
//! because the index is local, a research query has a rate limit and a throttled
//! source comes back degraded rather than empty. A role that may read a note is
//! not thereby a role that may make outbound requests.
//!
//! The names are the kernel capability names (`namespace.member`, see
//! `crates/replen-kernel/src/capability.rs`) and the `replen-permissions` action names
//! (`docs/permissions.md`), so a grant, a broker request and an event line use
//! one spelling. `replen-roles` does not depend on `replen-permissions` - the census
//! does not declare it, and a data crate that reached for the broker would
//! invert the layering - so the correspondence is a property the wiring item
//! asserts, not one this crate can.
//!
//! # Why three halves and not one enum with a flag
//!
//! Because the flag would be the thing a future writer forgets. A read-only role
//! holds a [`ReadOnlyGrant`](crate::replen_roles::ReadOnlyGrant), which has a read set and a
//! run set and no write set at all: there is no field for a
//! [`WriteCapability`] to be stored in, so no dispatch path can produce one for
//! it. Splitting the vocabulary is what makes that type possible. It is the same
//! move `replen-labels` made when it gave the model-facing type no facet variant
//! rather than a check that refuses one.
//!
//! # The run half is honest about what it is not
//!
//! A reviewer runs the acceptance commands, so it holds `proc.exec`, and a
//! command can write a file. This crate does not pretend otherwise: the grant
//! says which *namespaces* a run may reach, and the write path of a `proc.exec`
//! is contained by the landlock ruleset and the permission broker in front of
//! the process, not by this enum. `SPEC.md` and `AGENTS.md` both say the same
//! thing, and a crate that claimed otherwise would be the second, false
//! boundary.

use core::fmt;

use serde::{Deserialize, Serialize};

use crate::replen_roles::grant::Refusal;

/// Declare one half of the vocabulary: the enum, its names, and the reader that
/// turns a name back.
///
/// Written once because the three halves have the same shape, and the name is
/// spelled out rather than derived from the variant: a half that renames a
/// variant without renaming its name would silently change what a recorded
/// grant means.
macro_rules! vocabulary {
    (
        $(#[$meta:meta])*
        pub enum $name:ident {
            $(
                $(#[$variant_meta:meta])*
                $variant:ident => $tag:literal
            ),+ $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
        pub enum $name {
            $(
                $(#[$variant_meta])*
                #[serde(rename = $tag)]
                $variant,
            )+
        }

        impl $name {
            /// Every value, in declaration order.
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];

            /// The name a grant, a broker request and a log line use.
            #[must_use]
            pub const fn name(self) -> &'static str {
                match self {
                    $(Self::$variant => $tag),+
                }
            }

            /// Read a name back, or `None` when this half has no such value.
            #[must_use]
            pub fn from_name(text: &str) -> Option<Self> {
                match text {
                    $($tag => Some(Self::$variant),)+
                    _ => None,
                }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str(self.name())
            }
        }
    };
}

vocabulary! {
    /// A capability that reads and changes nothing.
    ///
    /// All but one member reads a durable artifact on this machine;
    /// [`Self::Research`] reads a network and is here because it changes
    /// nothing, which is what the half means.
    pub enum ReadCapability {
        /// Read a file.
        FsRead => "fs.read",
        /// List a directory.
        FsList => "fs.list",
        /// Status, log, diff, show.
        GitRead => "git.read",
        /// Read the knowledge index.
        KnowledgeRead => "knowledge.read",
        /// Ask the keyless paper sources, over the network.
        ///
        /// A separate capability from [`Self::KnowledgeRead`], and the
        /// distinction is the point (`A6.19`): the knowledge index is local and
        /// touches nothing outside the machine, while a research query leaves
        /// it, has a rate limit, and can come back *degraded* rather than empty.
        /// Folding the two would mean every role that may read a note may also
        /// make outbound requests, which is a widening nobody asked for.
        Research => "research.read",
        /// Read a vault note.
        VaultRead => "vault.read",
        /// Read the plan.
        PlanRead => "plan.read",
        /// Read the budget.
        BudgetRead => "budget.read",
    }
}

vocabulary! {
    /// A capability that changes a durable artifact.
    ///
    /// A read-only role cannot hold one of these: see
    /// [`ReadOnlyGrant`](crate::replen_roles::ReadOnlyGrant).
    pub enum WriteCapability {
        /// Write, append, rename onto, or truncate a file.
        FsWrite => "fs.write",
        /// Replace a region of a file.
        FsEdit => "fs.edit",
        /// Unlink or rmdir.
        FsDelete => "fs.delete",
        /// Move or rename a file.
        FsMove => "fs.move",
        /// Commit, branch, reset or checkout.
        GitWrite => "git.write",
        /// Compose a plan edit. A human applies it: `plan.write` is one of the
        /// actions the broker refuses for every non-human principal.
        PlanWrite => "plan.write",
        /// Move a plan step between its states. A human performs it.
        PlanTransition => "plan.transition",
        /// Move a work item between its four states. A human performs it.
        ItemTransition => "item.transition",
    }
}

vocabulary! {
    /// A capability that runs something.
    ///
    /// The three of them reach work this crate does not describe: a process, a
    /// gate, a skill. What such a thing writes is contained by the sandbox and
    /// the broker, and the doc comment on this module says so rather than
    /// implying a guarantee the enum cannot make.
    pub enum RunCapability {
        /// Run a process to completion.
        ProcExec => "proc.exec",
        /// Run a project gate.
        GateRun => "gate.run",
        /// Activate or call a skill.
        SkillCall => "skill.call",
        /// Spawn a subagent.
        AgentSpawn => "agent.spawn",
        /// Cancel a running subagent.
        AgentCancel => "agent.cancel",
        /// Ask for more budget.
        BudgetRequest => "budget.request",
    }
}

/// One capability, as a name resolves to it.
///
/// The three halves are three variants, and a name outside all three is a
/// refusal rather than a catch-all. [`Capability::parse`] is the only door a
/// string comes through; everything after it is typed, which is what lets a
/// grant be a set of values rather than a set of spellings.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
pub enum Capability {
    /// Reads and changes nothing.
    Read(ReadCapability),
    /// Changes a durable artifact.
    Write(WriteCapability),
    /// Runs something.
    Run(RunCapability),
}

impl Capability {
    /// Read a capability from its name.
    ///
    /// # Errors
    ///
    /// [`Refusal::UnknownCapability`] when no half carries that name. The
    /// refusal names the string, because the string is what the model wrote.
    pub fn parse(name: &str) -> Result<Self, Refusal> {
        if let Some(capability) = ReadCapability::from_name(name) {
            return Ok(Self::Read(capability));
        }
        if let Some(capability) = WriteCapability::from_name(name) {
            return Ok(Self::Write(capability));
        }
        if let Some(capability) = RunCapability::from_name(name) {
            return Ok(Self::Run(capability));
        }
        Err(Refusal::UnknownCapability {
            name: name.to_owned(),
        })
    }

    /// The name a grant, a broker request and a log line use.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Read(capability) => capability.name(),
            Self::Write(capability) => capability.name(),
            Self::Run(capability) => capability.name(),
        }
    }

    /// Every capability, the three halves in order.
    ///
    /// Built from the halves rather than written out a fourth time, so a
    /// capability added to a half appears here without an edit and cannot be
    /// forgotten in one table but not the other.
    #[must_use]
    pub fn all() -> Vec<Self> {
        let reads = ReadCapability::ALL.iter().copied().map(Self::Read);
        let writes = WriteCapability::ALL.iter().copied().map(Self::Write);
        let runs = RunCapability::ALL.iter().copied().map(Self::Run);
        reads.chain(runs).chain(writes).collect()
    }

    /// Whether this capability changes a durable artifact.
    ///
    /// For reporting: a role's grant is the gate, and this method is what a
    /// report reads to say why. It is never the thing that refuses a call.
    #[must_use]
    pub const fn writes(self) -> bool {
        matches!(self, Self::Write(_))
    }

    /// The namespace half of the name: the door a tool is grouped under.
    ///
    /// `fs.read` and `fs.write` are two members of one namespace, which is what
    /// a role's tool list is a list of. The split is on the name rather than on
    /// the variant, so a capability cannot be in a namespace its name does not
    /// spell.
    #[must_use]
    pub fn namespace(self) -> &'static str {
        let name = self.name();
        name.split_once('.')
            .map_or(name, |(namespace, _)| namespace)
    }
}

impl fmt::Display for Capability {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.name())
    }
}

#[cfg(test)]
mod tests {
    use super::{Capability, ReadCapability, RunCapability, WriteCapability};

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn every_capability_round_trips_through_its_name() -> Fallible {
        for capability in Capability::all() {
            let parsed = Capability::parse(capability.name())?;
            assert_eq!(
                parsed,
                capability,
                "{} did not round-trip",
                capability.name()
            );
            assert!(
                capability.name().contains('.'),
                "{} is not `namespace.member`",
                capability.name()
            );
        }
        Ok(())
    }

    #[test]
    fn no_two_capabilities_share_a_name() -> Fallible {
        let mut names: Vec<&str> = Capability::all().iter().map(|c| c.name()).collect();
        let before = names.len();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), before, "two capabilities share a name");
        assert_eq!(
            before,
            ReadCapability::ALL.len() + WriteCapability::ALL.len() + RunCapability::ALL.len()
        );
        Ok(())
    }

    #[test]
    fn a_name_outside_the_vocabulary_is_refused_by_name() {
        let refusal = Capability::parse("fs.chmod");
        assert!(matches!(
            refusal,
            Err(super::Refusal::UnknownCapability { ref name }) if name == "fs.chmod"
        ));
        assert!(Capability::parse("FS.READ").is_err());
        assert!(Capability::parse("").is_err());
    }

    #[test]
    fn every_capability_names_its_namespace() -> Fallible {
        for capability in Capability::all() {
            let namespace = capability.namespace();
            assert_ne!(namespace, "");
            assert!(
                capability.name().starts_with(&format!("{namespace}.")),
                "{} is not in `{namespace}`",
                capability.name()
            );
        }
        assert_eq!(Capability::parse("fs.write")?.namespace(), "fs");
        Ok(())
    }

    #[test]
    fn the_write_half_is_the_one_that_says_it_writes() -> Fallible {
        for capability in Capability::all() {
            let is_write = matches!(capability, Capability::Write(_));
            assert_eq!(capability.writes(), is_write, "{capability}");
        }
        assert!(Capability::parse("fs.write")?.writes());
        assert!(!Capability::parse("fs.read")?.writes());
        assert!(!Capability::parse("proc.exec")?.writes());
        Ok(())
    }
}
