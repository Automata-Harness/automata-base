//! One grant: a path and what may be done to it.
//!
//! Three accesses and no more. The missing fourth - read, write *and* execute -
//! is the one that matters: a directory a process may both write to and execute
//! from is a directory it can put a program in and run it, which is a complete
//! escape from every other rule in the profile. The workspace is therefore
//! [`Access::ReadWrite`] and never executable, and a cell that wants to run
//! something runs an interpreter from `/usr/bin` over a file it read.
//!
//! [`Grant::covers`] is the prediction `Profile::decide` is built from, and it
//! is deliberately simple: a grant covers a path when the path is at or below
//! the grant's own path. Landlock's rule is the same containment, applied to
//! the inode the kernel resolves, which is why the two can disagree about a
//! symlink and why the ruleset is the one that decides.

use std::path::{Path, PathBuf};

/// What a process may do with a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Access {
    /// Read and list.
    Read,
    /// Read, list and execute.
    ReadExecute,
    /// Read, list, create files, directories, symlinks, sockets and FIFOs in,
    /// write to, rename within and remove from.
    ///
    /// Device nodes are not among the objects it may create: the ruleset
    /// handles `FS_MAKE_CHAR` and `FS_MAKE_BLOCK` and no access allows them.
    ReadWrite,
}

impl Access {
    /// The flag the launcher's argv spells this access with.
    #[must_use]
    pub const fn flag(self) -> &'static str {
        match self {
            Self::Read => "--ro",
            Self::ReadExecute => "--rx",
            Self::ReadWrite => "--rw",
        }
    }

    /// The short form a listing shows.
    #[must_use]
    pub const fn short(self) -> &'static str {
        match self {
            Self::Read => "ro",
            Self::ReadExecute => "rx",
            Self::ReadWrite => "rw",
        }
    }

    /// The flag this access is written with, if it is one of the three.
    #[must_use]
    pub fn from_flag(flag: &str) -> Option<Self> {
        match flag {
            "--ro" => Some(Self::Read),
            "--rx" => Some(Self::ReadExecute),
            "--rw" => Some(Self::ReadWrite),
            _ => None,
        }
    }

    /// Whether this access permits writing.
    #[must_use]
    pub const fn writes(self) -> bool {
        matches!(self, Self::ReadWrite)
    }

    /// Whether this access permits executing.
    #[must_use]
    pub const fn executes(self) -> bool {
        matches!(self, Self::ReadExecute)
    }
}

/// What a caller wants to do with a path, for [`crate::replen_sandbox::Profile::decide`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Need {
    /// Open a file.
    Read,
    /// Enumerate a directory.
    List,
    /// Create, write, rename onto or remove.
    Write,
    /// Execute a program.
    Execute,
}

impl Need {
    /// Whether an access satisfies this need.
    #[must_use]
    pub const fn satisfied_by(self, access: Access) -> bool {
        match self {
            Self::Read | Self::List => true,
            Self::Write => access.writes(),
            Self::Execute => access.executes(),
        }
    }

    /// The need as a noun a sentence can use.
    #[must_use]
    pub const fn noun(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::List => "listing",
            Self::Write => "write",
            Self::Execute => "execution",
        }
    }
}

/// A path, what may be done to it, and nothing else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    path: PathBuf,
    access: Access,
}

impl Grant {
    /// A grant. It is not validated here: [`crate::replen_sandbox::Profile::grant`] is the
    /// constructor that refuses what it cannot express, and this one exists so
    /// a caller that already resolved a path can build a value.
    #[must_use]
    pub fn new(path: impl Into<PathBuf>, access: Access) -> Self {
        Self {
            path: path.into(),
            access,
        }
    }

    /// The path, as it was resolved when the grant was written down.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// What may be done to it.
    #[must_use]
    pub const fn access(&self) -> Access {
        self.access
    }

    /// Whether this grant covers `path` for `need`.
    ///
    /// Containment only, with no symlink resolution: `path` is compared as it
    /// is written, which is why the caller resolves it first. A grant on `/usr`
    /// covers `/usr/bin/python3`; a grant on `/usr/bin` does not cover `/usr`.
    #[must_use]
    pub fn covers(&self, path: &Path, need: Need) -> bool {
        path.starts_with(&self.path) && need.satisfied_by(self.access)
    }
}

impl std::fmt::Display for Grant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}", self.access.short(), self.path.display())
    }
}
