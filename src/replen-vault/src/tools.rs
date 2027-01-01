//! The annotation tools: create, read, update, move and delete a note, with an
//! optimistic concurrency check on every write.
//!
//! # One rule, and every tool carries it
//!
//! A write is allowed only if the note is still what the caller read. The
//! caller passes the content hash it saw - [`Precondition::Hash`] for an
//! existing note - and the store compares it at the moment of the mutation. A
//! mismatch is [`Refusal::Stale`], which carries three facts: the hash that was
//! expected, the [`Snapshot`] that is there now, and the [`Draft`] the caller
//! was about to write. That is what makes the refusal optimistic rather than a
//! lock, and safe rather than a lost update: the loser re-reads, applies its
//! annotation to the new bytes, and writes again with the new hash. Nothing is
//! dropped on the floor.
//!
//! `Precondition::Absent` is the create case: `note_create` uses it, and it is
//! the only tool that may. Every update-shaped tool refuses `Absent` with
//! [`Refusal::InvalidArgument`] before it touches the store, so an update without
//! a hash the caller read is not expressible through this surface.
//!
//! # Who writes, and where the single writer stays
//!
//! This module computes the exact bytes of an edit and hands them to a
//! [`Store`], whose three mutating methods all take a [`Precondition`] and
//! compare it atomically. The store that writes to disk is
//! [`crate::replen_vault::store::DiskStore`], a temp file compared inside a critical section
//! and renamed onto the target; [`Note::write_normalized`] as it stands cannot
//! be that store, because it renders through `render_normalized()`, which sorts
//! frontmatter keys and strips trailing whitespace. This module contains no
//! filesystem write, so it cannot become a second writer by accident.
//!
//! A store that writes the bytes it is handed writes exactly the edit the tool
//! computed. A store that normalises them does not: [`Tools::section_update`]
//! promises that every byte outside the target section is unchanged, and a
//! normalised write would change trailing whitespace and frontmatter order
//! elsewhere in the file. The contract on [`Store`] says so explicitly, because
//! the promise is the tool's and the normalisation would be the store's.
//!
//! # Permissions
//!
//! Every call asks a [`WriteAuthority`] before it opens a note: a read asks
//! `vault.read`, a mutation asks `vault.write`, and a move asks `vault.write`
//! on both paths because both change. The read check is not ceremony: the
//! vault actions are name resources in the broker's table, so the authority
//! resolves the note path with the permission crate's `PathResource` and
//! refuses a symlink that leaves the vault. A read that skipped it would make
//! a `vault.read` rule inert and would follow such a link. The daemon's
//! authority is the permission broker's `Broker::check`; it is a trait
//! here because this crate's manifest does not depend on `replen-permissions`, and
//! a refusal is returned as [`Refusal::Denied`] rather than as a panic or a
//! silent default.
//!
//! The authority also refuses a **read** and a **byte write** of a note that
//! has a hardlink. A hardlink is a second directory entry for the same inode,
//! and resolution cannot see it: `public/hard.md` resolves to
//! `public/hard.md`, so the `public/` rule allows the name while the bytes are
//! `internal/b.md`'s. The refusal is [`Refusal::Path`] with
//! [`PathDefect::Hardlinked`], it names the path and the link count, and it
//! comes after the rule has allowed the name so that a denied name still
//! reports its rule. A write asks it **before** it reads the note it compares,
//! so a stale-shaped call cannot return the snapshot the read rule refuses; the
//! stale a rename or a delete still produces is passed through the same check
//! before it leaves the tool.
//!
//! A **rename** and a **delete** are not refused. They move or remove a
//! directory entry, not the inode's bytes, and they are how the extra link is
//! removed. [`Effect`] says which of the three a call is: the authority needs
//! to know because `vault.write` is one action and the tools are not one
//! operation.
//!
//! # Section updates are byte surgery, not a re-render
//!
//! [`Tools::section_update`] finds the heading's line, keeps every line before
//! it and every line from the next heading of the same or a higher level, and
//! replaces only the lines between them. The heading line itself is kept
//! verbatim. This is why the rest of the note keeps its frontmatter order,
//! trailing spaces, CRLF endings and missing final newline: none of those bytes
//! pass through the renderer.
//!
//! # Frontmatter merges keys; it never replaces the block
//!
//! [`Tools::frontmatter_update`] replaces the value of a key that exists,
//! removes that key's old continuation lines, keeps every other key, comment
//! and blank line in place, and appends a key the note does not have. The line
//! of a key being updated is replaced whole, so an inline comment on that line
//! goes with the old value. The block is never sorted or re-rendered.
//!
//! A scalar is written unquoted only when it is provably a plain string in
//! both YAML 1.1 and YAML 1.2: the first character is an ASCII letter, a
//! digit, `_` or `/`, the rest are ASCII letters, digits, spaces and
//! `_ . / + ( ) -`, there is no leading or trailing space, and it does not
//! read as a null, a boolean, a number or a date. Anything else is written
//! inside double quotes, which is a string in both schemas. A value that would
//! need an escape inside those quotes - a double quote, a backslash, a tab or a
//! line break - is refused, and so is a value holding any character outside the
//! set YAML calls printable (the C0 and C1 controls other than tab and the line
//! breaks, DEL, and the noncharacters `U+FFFE` and `U+FFFF`). The crate has no
//! YAML library to prove an escaped form round-trips, and a wrongly written
//! scalar is a corrupt note in the editor the user has open.
//!
//! # The agent leaves a mark
//!
//! [`Tools::note_create`] merges `origin: agent` and `session: <id>` into the
//! note's frontmatter, creating the block when the source has none. The mark is
//! a fact about who wrote the file, not a second identity: the hash is a
//! precondition and a return value, never a key an anchor is attached to, so
//! writing the mark cannot break a link that an anchor named.

use core::fmt;

use crate::replen_graph::schema::digest;

use crate::replen_vault::error::{CODE_INVALID, CODE_MISSING, CODE_PATH, NoteDefect, PathDefect};
use crate::replen_vault::note::{Note, NotePath};
use crate::replen_vault::parse::inline::scan;
use crate::replen_vault::parse::line;
use crate::replen_vault::parse::{Document, Entry, Frontmatter, Inline, Wikilink};

/// The permission action every mutation asks for.
///
/// `docs/permissions.md` declares it: a mutate action on a note path, `ask` by
/// default. The tool never performs the check itself; it asks the injected
/// [`WriteAuthority`], which the daemon backs with the broker.
pub const VAULT_WRITE: &str = "vault.write";

/// The permission action every read asks for.
///
/// `docs/permissions.md` declares it: a read action on a note path, `allow` by
/// default. A read asks it too, because the authority resolves the path with
/// the permission crate's resolver and refuses a symlink that leaves the
/// vault; a read that skipped the check would make a `vault.read` rule inert.
pub const VAULT_READ: &str = "vault.read";

/// The refusal code for a write whose precondition no longer holds.
///
/// The item calls this error `STALE_STATE`; the closed-set code in
/// `docs/errors.md` is `state.conflict`, and a code that exists only in a
/// `match` arm is a defect (`crate::replen_vault::error`), so the code is the documented one
/// and the name is here for the reader who came looking for the item's word.
pub const STALE_STATE: &str = "state.conflict";

/// The code a refused permission carries.
pub const PERMISSION_DENIED: &str = "permission.denied";

/// The code an argument the tool cannot act on carries.
pub const TOOL_INVALID_ARGUMENT: &str = "tool.invalid_argument";

/// The code a store failure carries.
///
/// `tool.failed` is the closed set's answer for "the tool ran and failed"; the
/// store's own reason is in the refusal, and this code does not pretend the
/// note was the problem.
pub const TOOL_FAILED: &str = "tool.failed";

/// The frontmatter key that records who wrote a note.
pub const ORIGIN_KEY: &str = "origin";

/// The frontmatter key that records the session that wrote a note.
pub const SESSION_KEY: &str = "session";

/// The origin an agent-created note carries.
pub const AGENT_ORIGIN: &str = "agent";

/// A note as it was read, and the content hash a write must carry.
///
/// The hash is [`digest`] of the source, and it is computed by the constructor:
/// a snapshot whose hash disagrees with its bytes cannot be built through this
/// type, so a caller that passes [`Precondition::Hash`] is passing the hash of
/// what it read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    path: NotePath,
    source: String,
    hash: String,
}

impl Snapshot {
    /// A snapshot of `source` at `path`.
    #[must_use]
    pub fn new(path: NotePath, source: String) -> Self {
        let hash = digest(&source);
        Self { path, source, hash }
    }

    /// The note's path.
    #[must_use]
    pub const fn path(&self) -> &NotePath {
        &self.path
    }

    /// The note's bytes.
    #[must_use]
    pub fn source(&self) -> &str {
        &self.source
    }

    /// The content hash of [`Snapshot::source`].
    #[must_use]
    pub fn hash(&self) -> &str {
        &self.hash
    }

    /// The snapshot as a parsed note.
    ///
    /// # Errors
    ///
    /// Returns [`NoteDefect`] when the bytes do not parse. A snapshot comes
    /// from a store that read a note, so this is a defence against a store
    /// handing back bytes that were never a note, not a normal outcome.
    pub fn note(&self) -> Result<Note, NoteDefect> {
        Note::parse(self.path.clone(), self.source.clone())
    }
}

/// What the caller read, and what the note must still be for the write to
/// happen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Precondition {
    /// The note did not exist: the create case, and only the create case.
    Absent,
    /// The note's content hash was this when the caller read it.
    Hash(String),
}

impl Precondition {
    /// A precondition from the snapshot the caller read.
    #[must_use]
    pub fn of(snapshot: &Snapshot) -> Self {
        Self::Hash(snapshot.hash().to_owned())
    }

    /// Whether `current` is the state this precondition names.
    ///
    /// `None` is the note not existing. A hash precondition never matches a
    /// missing note, and `Absent` never matches one that exists.
    #[must_use]
    pub fn matches(&self, current: Option<&Snapshot>) -> bool {
        match (self, current) {
            (Self::Absent, None) => true,
            (Self::Hash(expected), Some(snapshot)) => snapshot.hash() == expected,
            (Self::Absent, Some(_)) | (Self::Hash(_), None) => false,
        }
    }
}

impl fmt::Display for Precondition {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Absent => formatter.write_str("the note to be absent"),
            Self::Hash(hash) => write!(formatter, "hash {hash}"),
        }
    }
}

/// What a refused write was about to do.
///
/// A stale refusal that named only "conflict" would make the caller re-derive
/// its edit from memory or lose it. Every variant carries the payload the tool
/// was given, or the exact bytes it computed, so the loser of a race can merge
/// its intent into the new state instead of starting over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Draft {
    /// The exact bytes the write would have put on disk.
    Note(String),
    /// The body a section update was about to write.
    Section {
        /// The anchor that named the section.
        anchor: String,
        /// The body that would have replaced the section's content.
        body: String,
    },
    /// The keys a frontmatter update was about to set.
    Frontmatter(Vec<(String, String)>),
    /// The link a note was about to gain or lose.
    Link {
        /// The link target, as the caller wrote it.
        target: String,
        /// Whether the operation was an unlink.
        remove: bool,
    },
    /// The move that was about to happen.
    Move {
        /// Where the note was.
        from: NotePath,
        /// Where it was going.
        to: NotePath,
    },
    /// The note that was about to be deleted.
    Delete(NotePath),
}

impl fmt::Display for Draft {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Note(_) => formatter.write_str("the note bytes"),
            Self::Section { anchor, .. } => write!(formatter, "the `{anchor}` section body"),
            Self::Frontmatter(keys) => {
                let names: Vec<&str> = keys.iter().map(|(key, _)| key.as_str()).collect();
                write!(formatter, "frontmatter keys {}", names.join(", "))
            }
            Self::Link { target, remove } => {
                if *remove {
                    write!(formatter, "removing `[[{target}]]`")
                } else {
                    write!(formatter, "adding `[[{target}]]`")
                }
            }
            Self::Move { from, to } => write!(formatter, "moving {from} to {to}"),
            Self::Delete(path) => write!(formatter, "deleting {path}"),
        }
    }
}

/// Why a write did not happen, in the stale case.
///
/// The payload is the point: it carries both sides of the race and the work the
/// caller was about to commit, so a conflict costs a re-read and never a draft.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaleState {
    path: NotePath,
    expected: Precondition,
    current: Option<Snapshot>,
    draft: Draft,
}

impl StaleState {
    /// The two states and the draft that was refused.
    #[must_use]
    pub const fn new(
        path: NotePath,
        expected: Precondition,
        current: Option<Snapshot>,
        draft: Draft,
    ) -> Self {
        Self {
            path,
            expected,
            current,
            draft,
        }
    }

    /// The note the write named.
    #[must_use]
    pub const fn path(&self) -> &NotePath {
        &self.path
    }

    /// What the caller expected.
    #[must_use]
    pub const fn expected(&self) -> &Precondition {
        &self.expected
    }

    /// What is there now; `None` when the note was deleted underneath.
    #[must_use]
    pub const fn current(&self) -> Option<&Snapshot> {
        self.current.as_ref()
    }

    /// The current content hash, when the note still exists.
    #[must_use]
    pub fn current_hash(&self) -> Option<&str> {
        self.current.as_ref().map(Snapshot::hash)
    }

    /// What the caller was about to write, kept so the work is not lost.
    #[must_use]
    pub const fn draft(&self) -> &Draft {
        &self.draft
    }
}

impl fmt::Display for StaleState {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "stale state on `{}`: expected {}, found {}; the draft ({}) is kept",
            self.path,
            self.expected,
            self.current_hash().unwrap_or("the note deleted"),
            self.draft
        )
    }
}

/// Why an annotation tool refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// The note changed since the caller read it.
    Stale(Box<StaleState>),
    /// The permission broker refused the write.
    Denied {
        /// The action that was asked for.
        action: &'static str,
        /// The note the action named.
        path: NotePath,
        /// Why the authority refused.
        reason: String,
    },
    /// The note the caller named does not exist.
    Missing {
        /// The note.
        path: NotePath,
    },
    /// The anchor names no heading in the note.
    NoSuchSection {
        /// The note.
        path: NotePath,
        /// The anchor, as the caller wrote it.
        anchor: String,
    },
    /// The call cannot be carried out as written.
    InvalidArgument {
        /// The parameter that cannot be used.
        field: &'static str,
        /// What is wrong with it.
        detail: String,
    },
    /// The resulting bytes are not a note the parser can read.
    Note {
        /// The note.
        path: NotePath,
        /// What is wrong and where.
        defect: NoteDefect,
    },
    /// The path the caller named cannot be used.
    Path {
        /// The path, as written.
        path: String,
        /// Why it cannot be used.
        defect: PathDefect,
    },
    /// The store could not carry out the operation.
    ///
    /// This is an operating-system failure, not a note's defect: the note was
    /// not read, written, renamed or removed at all, or was interrupted part
    /// way. The reason is the system's own sentence, and the operation names
    /// which call it was (`read`, `lock`, `rename`, `remove`, ...) so a caller
    /// can tell a full disk from a permission.
    Store {
        /// The note the operation named.
        path: NotePath,
        /// Which step failed.
        operation: &'static str,
        /// The operating system's reason, as it stated it.
        reason: String,
    },
}

impl Refusal {
    /// The stable code a caller branches on.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Stale(_) => STALE_STATE,
            Self::Denied { .. } => PERMISSION_DENIED,
            Self::Missing { .. } | Self::NoSuchSection { .. } => CODE_MISSING,
            Self::InvalidArgument { .. } => TOOL_INVALID_ARGUMENT,
            Self::Note { .. } => CODE_INVALID,
            Self::Path { .. } => CODE_PATH,
            Self::Store { .. } => TOOL_FAILED,
        }
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Stale(state) => write!(formatter, "{state}"),
            Self::Denied {
                action,
                path,
                reason,
            } => write!(formatter, "`{action}` on `{path}` was refused: {reason}"),
            Self::Missing { path } => write!(formatter, "no note at `{path}`"),
            Self::NoSuchSection { path, anchor } => {
                write!(formatter, "`{path}` has no section named `{anchor}`")
            }
            Self::InvalidArgument { field, detail } => {
                write!(formatter, "`{field}`: {detail}")
            }
            Self::Note { path, defect } => write!(formatter, "{path}:{defect}"),
            Self::Path { path, defect } => write!(formatter, "`{path}`: {defect}"),
            Self::Store {
                path,
                operation,
                reason,
            } => write!(formatter, "`{operation}` on `{path}` failed: {reason}"),
        }
    }
}

impl std::error::Error for Refusal {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Note { defect, .. } => Some(defect),
            Self::Path { defect, .. } => Some(defect),
            Self::Stale(_)
            | Self::Denied { .. }
            | Self::Missing { .. }
            | Self::NoSuchSection { .. }
            | Self::InvalidArgument { .. }
            | Self::Store { .. } => None,
        }
    }
}

/// What a tool call will do to the note it names.
///
/// The vault has one mutate action, [`VAULT_WRITE`], and it covers three calls
/// with different inode effects. A **write** replaces or edits the note's
/// bytes, a **rename** moves a directory entry, and a **delete** removes one.
/// The authority is told which, because a hardlink is a second name for one
/// inode: a byte write through the allowed name would change the bytes the
/// denied name reaches, while a rename or a delete only moves the name, and
/// refusing those would refuse the remedy that removes the extra link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    /// The note's bytes are read and may reach the caller.
    Read,
    /// The note's bytes are replaced or edited.
    Write,
    /// A directory entry naming the note is renamed or removed; the inode's
    /// bytes are untouched.
    Name,
}

/// The permission check every tool asks before it does anything.
///
/// The daemon implements this by asking the permission broker for
/// [`VAULT_WRITE`] before a mutation and [`VAULT_READ`] before a read, on the
/// note path. Keeping it a trait here means a [`Tools`] cannot be built without
/// one, every method goes through `Tools::authorize`, and the tests hand it a
/// recorder that fails when a call is missing.
pub trait WriteAuthority {
    /// Ask for `action` on `path`, saying what the call does to the note.
    ///
    /// The tool passes [`VAULT_WRITE`] before a mutation and [`VAULT_READ`]
    /// before a read. A refusal is returned as-is; the tool does not downgrade
    /// a `deny` or a timed-out `ask` to an allow.
    ///
    /// # Errors
    ///
    /// Returns a [`Refusal`] when the action is not allowed, and
    /// [`Refusal::Path`] with [`PathDefect::Hardlinked`] when the effect reads
    /// or writes bytes and the note has another name.
    fn authorize(&self, action: &str, path: &NotePath, effect: Effect) -> Result<(), Refusal>;

    /// Refuse `path` when another directory entry reaches its bytes.
    ///
    /// [`authorize`](Self::authorize) applies this to a read and a byte write.
    /// A rename and a delete are allowed, but the snapshot such a call returns
    /// is the note's bytes, and a stale refusal carries them too, so the tools
    /// ask this again before a stale snapshot reaches a caller. A note with one
    /// name, a path that does not exist and a directory all pass.
    ///
    /// # Errors
    ///
    /// Returns [`Refusal::Path`] with [`PathDefect::Hardlinked`] when the note
    /// is a regular file that another name reaches.
    fn require_single_name(&self, path: &NotePath) -> Result<(), Refusal>;
}

/// Where a note's bytes live, and the one place a comparison and a mutation
/// happen together.
///
/// Every mutating method takes a [`Precondition`] and must check it against the
/// state it is about to replace, in one step that no other writer can
/// interleave with. A store that reads the hash, returns, and writes later is
/// not optimistic concurrency; it is last-writer-wins with extra steps, and the
/// concurrent tests - here against the in-memory double and in
/// `tests/disk_store.rs` against [`crate::replen_vault::store::DiskStore`] - are what hold
/// the seam to the promise.
///
/// A store writes the bytes it is handed. It does not normalise them: the
/// tools' byte-preservation promise (see the module documentation) is a promise
/// about those bytes.
pub trait Store {
    /// The note as it is now, or `None` when there is no such note.
    ///
    /// # Errors
    ///
    /// Returns a [`Refusal`] when the store cannot read.
    fn read(&self, path: &NotePath) -> Result<Option<Snapshot>, Refusal>;

    /// Write `after` at `path` if `expected` still holds.
    ///
    /// # Errors
    ///
    /// Returns [`Refusal::Stale`] carrying the current state and
    /// [`Draft::Note`] of `after` when the precondition does not hold, and a
    /// [`Refusal`] when the write fails.
    fn compare_and_write(
        &mut self,
        path: &NotePath,
        expected: &Precondition,
        after: &str,
    ) -> Result<Snapshot, Refusal>;

    /// Delete `path` if `expected` still holds.
    ///
    /// # Errors
    ///
    /// Returns [`Refusal::Stale`] carrying the current state and
    /// [`Draft::Delete`] when the precondition does not hold, and a [`Refusal`]
    /// when the delete fails.
    fn compare_and_delete(
        &mut self,
        path: &NotePath,
        expected: &Precondition,
    ) -> Result<Snapshot, Refusal>;

    /// Move the note at `from` to `to` if `expected` still holds and `to` does
    /// not exist.
    ///
    /// # Errors
    ///
    /// Returns [`Refusal::Stale`] for a stale `from`, or for an occupied `to`
    /// with `Precondition::Absent` and [`Draft::Move`]; and a [`Refusal`] when
    /// the move fails.
    fn compare_and_move(
        &mut self,
        from: &NotePath,
        expected: &Precondition,
        to: &NotePath,
    ) -> Result<Snapshot, Refusal>;
}

/// The annotation tools over one vault.
///
/// The surface is one role's - the agent's - and every method names the note it
/// acts on. There is no method that writes a note without a precondition, and
/// no method that takes a whole batch: a caller that wants two writes does two
/// reads and two writes, so a collision on the second is reported rather than
/// half-applied.
pub struct Tools<'a> {
    authority: &'a dyn WriteAuthority,
}

impl<'a> Tools<'a> {
    /// The tools, over `authority`.
    #[must_use]
    pub fn new(authority: &'a dyn WriteAuthority) -> Self {
        Self { authority }
    }

    /// The authority every write is asked about.
    #[must_use]
    pub fn authority(&self) -> &dyn WriteAuthority {
        self.authority
    }

    /// Read one note and return the hash the next write must carry.
    ///
    /// # Errors
    ///
    /// Returns [`Refusal::Denied`] when the authority refuses `vault.read`, and
    /// [`Refusal::Missing`] when there is no note at `path`.
    pub fn note_read(&self, store: &dyn Store, path: &NotePath) -> Result<Snapshot, Refusal> {
        self.authorize(VAULT_READ, path, Effect::Read)?;
        store
            .read(path)?
            .ok_or_else(|| Refusal::Missing { path: path.clone() })
    }

    /// Create a note, marked with the agent origin and the session.
    ///
    /// The create precondition is [`Precondition::Absent`]: a note that already
    /// exists is a [`Refusal::Stale`] whose `current` is that note, so a create
    /// that raced another writer does not overwrite it.
    ///
    /// # Errors
    ///
    /// Returns [`Refusal::Denied`] when the write is refused, and
    /// [`Refusal::Note`] when the marked bytes do not parse.
    pub fn note_create(
        &self,
        store: &mut dyn Store,
        path: &NotePath,
        source: &str,
        session: &str,
    ) -> Result<Snapshot, Refusal> {
        if session.trim().is_empty() {
            return Err(Refusal::InvalidArgument {
                field: "session",
                detail: String::from("a note created by the agent names the session that wrote it"),
            });
        }
        let marked = merge_frontmatter(
            path,
            source,
            &[
                (String::from(ORIGIN_KEY), String::from(AGENT_ORIGIN)),
                (String::from(SESSION_KEY), session.to_owned()),
            ],
        )?;
        note_of(path, &marked)?;
        self.authorize(VAULT_WRITE, path, Effect::Write)?;
        store
            .compare_and_write(path, &Precondition::Absent, &marked)
            .map_err(|refusal| self.conceal_stale(refusal))
    }

    /// Replace a note's bytes in full, if it still has the hash the caller read.
    ///
    /// # Errors
    ///
    /// Returns [`Refusal::Stale`] when the note changed, and
    /// [`Refusal::InvalidArgument`] when `expected` is [`Precondition::Absent`].
    pub fn note_update(
        &self,
        store: &mut dyn Store,
        path: &NotePath,
        expected: &Precondition,
        source: &str,
    ) -> Result<Snapshot, Refusal> {
        require_hash(expected)?;
        note_of(path, source)?;
        self.authorize(VAULT_WRITE, path, Effect::Write)?;
        store
            .compare_and_write(path, expected, source)
            .map_err(|refusal| self.conceal_stale(refusal))
    }

    /// Replace one section's content, keeping every other byte of the note.
    ///
    /// The section starts at the heading `address` names and ends before the
    /// next heading of the same or a higher level. The heading line is kept
    /// verbatim; the body is supplied without the heading, and its line endings
    /// are written with the note's dominant terminator.
    ///
    /// A note whose last line has no terminator keeps that shape: the final
    /// terminator belongs to the note, not to the section, so it is not added
    /// when the section replaced is the last one.
    ///
    /// # Errors
    ///
    /// Returns [`Refusal::NoSuchSection`] when the anchor names no heading,
    /// [`Refusal::Stale`] when the note changed, and
    /// [`Refusal::InvalidArgument`] when `address` names another note.
    pub fn section_update(
        &self,
        store: &mut dyn Store,
        path: &NotePath,
        expected: &Precondition,
        address: &crate::replen_vault::index::SectionRef,
        body: &str,
    ) -> Result<Snapshot, Refusal> {
        require_hash(expected)?;
        if address.note() != path {
            return Err(Refusal::InvalidArgument {
                field: "section",
                detail: format!(
                    "the address names `{}`, not `{path}`; a section update edits one note",
                    address.note()
                ),
            });
        }
        self.authorize(VAULT_WRITE, path, Effect::Write)?;

        let draft = Draft::Section {
            anchor: address.anchor().to_owned(),
            body: body.to_owned(),
        };
        let current = self.checked_current(store, path, expected, draft)?;
        let after = section_after(path, current.source(), address.anchor(), body)?;
        note_of(path, &after)?;
        store
            .compare_and_write(path, expected, &after)
            .map_err(|refusal| self.conceal_stale(refusal))
    }

    /// Merge keys into the note's frontmatter, keeping every other key.
    ///
    /// # Errors
    ///
    /// Returns [`Refusal::InvalidArgument`] for a key or value this module
    /// cannot write as YAML, and [`Refusal::Stale`] when the note changed.
    pub fn frontmatter_update(
        &self,
        store: &mut dyn Store,
        path: &NotePath,
        expected: &Precondition,
        updates: &[(String, String)],
    ) -> Result<Snapshot, Refusal> {
        require_hash(expected)?;
        check_updates(updates)?;
        self.authorize(VAULT_WRITE, path, Effect::Write)?;

        let draft = Draft::Frontmatter(updates.to_vec());
        let current = self.checked_current(store, path, expected, draft)?;
        let after = merge_frontmatter(path, current.source(), updates)?;
        note_of(path, &after)?;
        store
            .compare_and_write(path, expected, &after)
            .map_err(|refusal| self.conceal_stale(refusal))
    }

    /// Append `[[target]]` to the note, keeping every other byte.
    ///
    /// A link is appended after the note's last byte; if the note did not end
    /// with a terminator, one is added first so the link is on its own line.
    ///
    /// # Errors
    ///
    /// Returns [`Refusal::InvalidArgument`] when `target` cannot be a wikilink
    /// target, and [`Refusal::Stale`] when the note changed.
    pub fn note_link(
        &self,
        store: &mut dyn Store,
        path: &NotePath,
        expected: &Precondition,
        target: &str,
    ) -> Result<Snapshot, Refusal> {
        require_hash(expected)?;
        check_target(target)?;
        self.authorize(VAULT_WRITE, path, Effect::Write)?;

        let draft = Draft::Link {
            target: target.to_owned(),
            remove: false,
        };
        let current = self.checked_current(store, path, expected, draft)?;
        let after = append_link(current.source(), target);
        note_of(path, &after)?;
        store
            .compare_and_write(path, expected, &after)
            .map_err(|refusal| self.conceal_stale(refusal))
    }

    /// Remove every wikilink to `target`, keeping every other byte.
    ///
    /// A link with an alias to the same destination is removed too: the
    /// destination is what `target` names, and `[[A|label]]` names `A`. A
    /// heading or a block anchor makes a different destination, so `[[A#X]]`
    /// and `[[A^b]]` are kept when `target` is `A`, because they point at a
    /// place inside `A` rather than at `A`. A note that does not link to it is
    /// [`Refusal::InvalidArgument`] rather than a silent no-op that would
    /// report a write that changed nothing.
    ///
    /// # Errors
    ///
    /// Returns [`Refusal::InvalidArgument`] when `target` is not a wikilink
    /// target or the note does not link to it, and [`Refusal::Stale`] when the
    /// note changed.
    pub fn note_unlink(
        &self,
        store: &mut dyn Store,
        path: &NotePath,
        expected: &Precondition,
        target: &str,
    ) -> Result<Snapshot, Refusal> {
        require_hash(expected)?;
        check_target(target)?;
        self.authorize(VAULT_WRITE, path, Effect::Write)?;

        let draft = Draft::Link {
            target: target.to_owned(),
            remove: true,
        };
        let current = self.checked_current(store, path, expected, draft)?;
        let (after, removed) = remove_links(current.source(), target);
        if removed == 0 {
            return Err(Refusal::InvalidArgument {
                field: "target",
                detail: format!("`{path}` does not link to `[[{target}]]`"),
            });
        }
        note_of(path, &after)?;
        store
            .compare_and_write(path, expected, &after)
            .map_err(|refusal| self.conceal_stale(refusal))
    }

    /// Move a note, keeping its bytes, if it still has the hash the caller read.
    ///
    /// Both paths are checked with the broker: the source loses a note and the
    /// destination gains one. The destination must not exist; an occupied one is
    /// [`Refusal::Stale`] on the destination, with that note in `current`.
    ///
    /// # Errors
    ///
    /// Returns [`Refusal::Denied`] for either path, [`Refusal::Stale`] for a
    /// stale source or an occupied destination, and
    /// [`Refusal::InvalidArgument`] when the two paths are equal.
    pub fn note_move(
        &self,
        store: &mut dyn Store,
        from: &NotePath,
        expected: &Precondition,
        to: &NotePath,
    ) -> Result<Snapshot, Refusal> {
        require_hash(expected)?;
        if from == to {
            return Err(Refusal::InvalidArgument {
                field: "to",
                detail: format!("`{from}` is already where it is"),
            });
        }
        self.authorize(VAULT_WRITE, from, Effect::Name)?;
        self.authorize(VAULT_WRITE, to, Effect::Name)?;
        store
            .compare_and_move(from, expected, to)
            .map_err(|refusal| self.conceal_stale(refusal))
    }

    /// Delete a note if it still has the hash the caller read.
    ///
    /// # Errors
    ///
    /// Returns [`Refusal::Stale`] when the note changed or was already deleted.
    pub fn note_delete(
        &self,
        store: &mut dyn Store,
        path: &NotePath,
        expected: &Precondition,
    ) -> Result<Snapshot, Refusal> {
        require_hash(expected)?;
        self.authorize(VAULT_WRITE, path, Effect::Name)?;
        store
            .compare_and_delete(path, expected)
            .map_err(|refusal| self.conceal_stale(refusal))
    }

    /// Ask the broker, then read the note the write is computed from.
    fn checked_current(
        &self,
        store: &dyn Store,
        path: &NotePath,
        expected: &Precondition,
        draft: Draft,
    ) -> Result<Snapshot, Refusal> {
        let current = store.read(path)?;
        if expected.matches(current.as_ref()) {
            current.ok_or_else(|| Refusal::Missing { path: path.clone() })
        } else {
            Err(self.conceal_stale(Refusal::Stale(Box::new(StaleState::new(
                path.clone(),
                expected.clone(),
                current,
                draft,
            )))))
        }
    }

    /// Never return a snapshot of a note whose bytes another name reaches.
    ///
    /// Among the refusals, a stale one is the only answer that carries the
    /// note's current bytes; a successful rename or delete returns the
    /// pre-image, which is the note the caller named. A byte write asks the
    /// single-name rule before it reads, so a hardlinked note is refused there;
    /// a rename and a delete are allowed to read to compare, and a note that
    /// gained a second name between the check and the read still reaches here.
    /// In both cases the refusal becomes the path refusal, which names the note
    /// and the link count and carries no bytes.
    fn conceal_stale(&self, refusal: Refusal) -> Refusal {
        let Refusal::Stale(state) = &refusal else {
            return refusal;
        };
        if state.current().is_none() {
            return refusal;
        }
        match self.authority.require_single_name(state.path()) {
            Ok(()) => refusal,
            Err(hidden) => hidden,
        }
    }

    fn authorize(
        &self,
        action: &'static str,
        path: &NotePath,
        effect: Effect,
    ) -> Result<(), Refusal> {
        self.authority.authorize(action, path, effect)
    }
}

/// Refuse the create precondition on an update-shaped tool.
fn require_hash(expected: &Precondition) -> Result<(), Refusal> {
    match expected {
        Precondition::Hash(_) => Ok(()),
        Precondition::Absent => Err(Refusal::InvalidArgument {
            field: "expected",
            detail: String::from(
                "an update carries the content hash the caller read; \
                 `Absent` is the precondition of a create",
            ),
        }),
    }
}

/// Parse `source` as a note, naming `path` when it is not one.
fn note_of(path: &NotePath, source: &str) -> Result<Note, Refusal> {
    Note::parse(path.clone(), source.to_owned()).map_err(|defect| Refusal::Note {
        path: path.clone(),
        defect,
    })
}

/// The bytes of `source` with one section's content replaced.
fn section_after(
    path: &NotePath,
    source: &str,
    anchor: &str,
    body: &str,
) -> Result<String, Refusal> {
    let document = Document::parse(source).map_err(|defect| Refusal::Note {
        path: path.clone(),
        defect,
    })?;
    let headings = document.headings();
    let position = headings
        .iter()
        .position(|heading| heading.slug == anchor || heading.text == anchor)
        .ok_or_else(|| Refusal::NoSuchSection {
            path: path.clone(),
            anchor: anchor.to_owned(),
        })?;
    let target = headings[position];
    let lines = line::split(source);
    let end = headings[position + 1..]
        .iter()
        .find(|heading| heading.level <= target.level)
        .map_or(lines.len(), |heading| heading.line - 1);

    let ending = document.ending();
    let terminated = end < lines.len() || source.ends_with('\n') || source.ends_with('\r');
    let terminator = if terminated {
        SectionTerminator::Present
    } else {
        SectionTerminator::Absent
    };
    let replacement = body_lines(body, ending, terminator);
    let mut after = String::with_capacity(source.len() + replacement.len());
    for line in &lines[..target.line] {
        after.push_str(line.raw());
    }
    if !replacement.is_empty() && !after.ends_with('\n') && !after.ends_with('\r') {
        after.push_str(ending);
    }
    after.push_str(&replacement);
    for line in &lines[end..] {
        after.push_str(line.raw());
    }
    Ok(after)
}

/// A section body as lines terminated the way the note is.
///
/// The final terminator belongs to the note, not to the section: when the
/// section runs to the end of an unterminated note (`terminated` is false),
/// the last body line is written without one, so a byte-preserving edit never
/// adds a newline the note did not have. A section followed by another heading
/// is always terminated, because the bytes of that heading start after it.
#[derive(Clone, Copy)]
enum SectionTerminator {
    Present,
    Absent,
}

fn body_lines(body: &str, ending: &str, terminator: SectionTerminator) -> String {
    let mut out = String::with_capacity(body.len() + ending.len());
    for line in line::split(body) {
        out.push_str(line.text());
        out.push_str(ending);
    }
    if matches!(terminator, SectionTerminator::Absent) && out.ends_with(ending) {
        out.truncate(out.len() - ending.len());
    }
    out
}

/// `source` with `[[target]]` appended on its own line.
fn append_link(source: &str, target: &str) -> String {
    let lines = line::split(source);
    let ending = line::dominant_ending(&lines);
    let mut after = String::with_capacity(source.len() + target.len() + 5);
    after.push_str(source);
    if !after.is_empty() && !after.ends_with('\n') && !after.ends_with('\r') {
        after.push_str(&ending);
    }
    after.push_str("[[");
    after.push_str(target);
    after.push_str("]]");
    after.push_str(&ending);
    after
}

/// `source` with every link to `target` removed, and how many were removed.
///
/// The line is rebuilt from the scanner's pieces, but a link that is *not* the
/// target is copied as the bytes the note wrote, not as
/// [`Wikilink::render`] would spell it: `[[ A ]]` is a legal link whose render
/// is `[[A]]`, and a rebuild from the parsed form would change a byte the edit
/// never named. Only the target's own span is removed.
fn remove_links(source: &str, target: &str) -> (String, usize) {
    let wanted = Wikilink::parse(target);
    let mut after = String::with_capacity(source.len());
    let mut removed = 0;
    for line in line::split(source) {
        after.push_str(&without_links(line.text(), &wanted, &mut removed));
        after.push_str(line.ending());
    }
    (after, removed)
}

/// One line with the links to `wanted` removed; `removed` counts them.
fn without_links(text: &str, wanted: &Wikilink, removed: &mut usize) -> String {
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0;
    for piece in scan(text) {
        match piece {
            Inline::Text(raw) | Inline::Code(raw) => {
                out.push_str(&raw);
                cursor += raw.len();
            }
            Inline::Tag(tag) => {
                out.push('#');
                out.push_str(&tag);
                cursor += 1 + tag.len();
            }
            Inline::Link(link) => {
                let (raw, end) = link_span(text, cursor, LinkDelimiter::Plain);
                if same_destination(&link, wanted) {
                    *removed += 1;
                } else {
                    out.push_str(raw);
                }
                cursor = end;
            }
            Inline::Embed(link) => {
                let (raw, end) = link_span(text, cursor, LinkDelimiter::Embed);
                if same_destination(&link, wanted) {
                    *removed += 1;
                } else {
                    out.push_str(raw);
                }
                cursor = end;
            }
        }
    }
    if cursor < text.len() {
        out.push_str(&text[cursor..]);
    }
    out
}

/// The raw span of the link that starts at `start`, and where it ends.
///
/// The scanner produced the link from exactly these bytes, so the opening
/// delimiter is there; a shape it did not produce is copied to the end rather
/// than sliced off a boundary that is not a boundary.
#[derive(Clone, Copy)]
enum LinkDelimiter {
    Plain,
    Embed,
}

fn link_span(text: &str, start: usize, delimiter: LinkDelimiter) -> (&str, usize) {
    let opening = if matches!(delimiter, LinkDelimiter::Embed) {
        3
    } else {
        2
    };
    let Some(inner) = text.get(start + opening..) else {
        return (&text[start..], text.len());
    };
    let Some(close) = inner.find("]]") else {
        return (&text[start..], text.len());
    };
    let end = start + opening + close + 2;
    (&text[start..end], end)
}

/// Whether two links name the same destination.
fn same_destination(link: &Wikilink, wanted: &Wikilink) -> bool {
    link.target() == wanted.target()
        && link.heading() == wanted.heading()
        && link.block() == wanted.block()
}

/// `source` with `updates` merged into its frontmatter.
fn merge_frontmatter(
    path: &NotePath,
    source: &str,
    updates: &[(String, String)],
) -> Result<String, Refusal> {
    let scalars = check_updates(updates)?;
    let document = Document::parse(source).map_err(|defect| Refusal::Note {
        path: path.clone(),
        defect,
    })?;

    let Some(frontmatter) = document.frontmatter() else {
        return Ok(without_frontmatter(source, updates, &scalars));
    };

    let lines = line::split(source);
    let close = frontmatter.line_count() - 1;
    let mut after = String::with_capacity(source.len() + updates.len() * 24);
    after.push_str(lines[0].raw());

    // Every inner line is emitted unless it is the value of a key being
    // updated or one of that key's continuation lines.
    let mut replaced = vec![false; lines.len()];
    let mut replacement: Vec<(usize, String)> = Vec::new();
    for (index, (key, _)) in updates.iter().enumerate() {
        if let Some(entry) = frontmatter.entries().find(|entry| entry.key() == key) {
            let start = entry.line() - 1;
            for slot in replaced
                .iter_mut()
                .skip(start)
                .take(entry.continuation().len() + 1)
            {
                *slot = true;
            }
            replacement.push((start, entry_line(entry, &scalars[index])));
        }
    }
    for index in 1..close {
        if replaced[index] {
            if let Some((_, line)) = replacement.iter().find(|(at, _)| *at == index) {
                after.push_str(line);
            }
            continue;
        }
        after.push_str(lines[index].raw());
    }

    // A key the block does not have is appended before the closing fence.
    let ending = closing_ending(frontmatter);
    for (index, (key, _)) in updates.iter().enumerate() {
        if !frontmatter.entries().any(|entry| entry.key() == key) {
            after.push_str(key);
            after.push_str(": ");
            after.push_str(&scalars[index]);
            after.push_str(&ending);
        }
    }
    for line in &lines[close..] {
        after.push_str(line.raw());
    }
    Ok(after)
}

/// A note with no frontmatter, given one holding `updates` and its old bytes
/// after it.
fn without_frontmatter(source: &str, updates: &[(String, String)], scalars: &[String]) -> String {
    let (bom, body) = source
        .strip_prefix('\u{feff}')
        .map_or(("", source), |rest| ("\u{feff}", rest));
    let ending = line::dominant_ending(&line::split(source));
    let mut after = String::with_capacity(source.len() + updates.len() * 24 + 8);
    after.push_str(bom);
    after.push_str("---");
    after.push_str(&ending);
    for (index, (key, _)) in updates.iter().enumerate() {
        after.push_str(key);
        after.push_str(": ");
        after.push_str(&scalars[index]);
        after.push_str(&ending);
    }
    after.push_str("---");
    after.push_str(&ending);
    after.push_str(body);
    after
}

/// One frontmatter line for an existing entry, with a new value.
///
/// The key's spelling and the line's terminator are kept; the old value and its
/// continuation lines are replaced. Everything else in the block is untouched.
fn entry_line(entry: &Entry, scalar: &str) -> String {
    let mut line = String::with_capacity(entry.key_raw().len() + scalar.len() + 4);
    line.push_str(entry.key_raw());
    line.push(':');
    line.push(' ');
    line.push_str(scalar);
    line.push_str(entry.ending());
    line
}

/// The terminator to use for a key appended to `frontmatter`.
fn closing_ending(frontmatter: &Frontmatter) -> String {
    let ending = frontmatter.close().ending();
    if ending.is_empty() {
        String::from("\n")
    } else {
        ending.to_owned()
    }
}

/// Refuse a key or value this writer cannot put in YAML without guessing, and
/// return the scalar text to write for each value.
fn check_updates(updates: &[(String, String)]) -> Result<Vec<String>, Refusal> {
    let mut seen: Vec<&str> = Vec::new();
    let mut scalars = Vec::with_capacity(updates.len());
    for (key, value) in updates {
        if !key_is_writable(key) {
            return Err(Refusal::InvalidArgument {
                field: "updates",
                detail: format!(
                    "`{key}` is not a frontmatter key this tool can write as a YAML string: \
                     it must start with a letter or `_`, hold only letters, digits, `_`, `-` \
                     and `.`, and not be a YAML keyword or a number"
                ),
            });
        }
        let scalar = scalar_text(value).map_err(|reason| Refusal::InvalidArgument {
            field: "updates",
            detail: format!("`{key}`: {reason}"),
        })?;
        if seen.contains(&key.as_str()) {
            return Err(Refusal::InvalidArgument {
                field: "updates",
                detail: format!("`{key}` is named twice; the last value would silently win"),
            });
        }
        seen.push(key);
        scalars.push(scalar);
    }
    Ok(scalars)
}

/// Whether `key` is a key this writer can spell as a YAML string.
fn key_is_writable(key: &str) -> bool {
    let Some(first) = key.chars().next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    key.chars()
        .all(|character| character.is_ascii_alphanumeric() || matches!(character, '_' | '-' | '.'))
        && !reads_as_other_type(key)
}

/// A scalar as it is written in the frontmatter, or why it cannot be.
///
/// The output is one of two shapes, and both are strings in YAML 1.1 and 1.2:
///
/// - a plain scalar, allowed only when [`plain_is_safe`] proves it cannot be
///   read as anything else;
/// - a double-quoted scalar, when the value contains an indicator, a colon, a
///   `#`, a leading or trailing space, or a digit-led shape the schemas
///   disagree about. Double quotes make the content literal, and nothing in
///   this crate has to decode an escape because a value that would need one is
///   refused before it gets here.
///
/// A value this writer cannot represent without an escape - a double quote, a
/// backslash, a tab or a line break - is an error, and so is a value holding a
/// character outside the set YAML calls printable. The crate has no YAML
/// library to prove the escaped form round-trips, so it refuses rather than
/// writing a scalar the user's editor would read differently.
fn scalar_text(value: &str) -> Result<String, String> {
    if let Some(character) = value.chars().find(|character| !yaml_printable(*character)) {
        return Err(format!(
            "`U+{:04X}` cannot be written in a YAML string without the note changing or becoming unreadable",
            u32::from(character)
        ));
    }
    if value
        .chars()
        .any(|character| matches!(character, '\t' | '\n' | '\r'))
    {
        return Err(String::from(
            "a tab or a line break would need a YAML escape this writer does not implement",
        ));
    }
    if value.contains('"') {
        return Err(String::from(
            "a double quote would need a YAML escape this writer does not implement",
        ));
    }
    if value.contains('\\') {
        return Err(String::from(
            "a backslash would be read as an escape inside the quotes it needs",
        ));
    }
    if plain_is_safe(value) {
        Ok(value.to_owned())
    } else {
        Ok(format!("\"{value}\""))
    }
}

/// Whether `character` is in the set YAML calls printable.
///
/// The set is YAML 1.2's `c-printable`, narrowed to refuse the C1 range as
/// well: a raw `NEL` (`U+0085`) is legal to the grammar and is folded to a
/// space inside a double-quoted scalar, so writing one would change the value
/// the caller asked for. What is left is tab, CR and LF; `U+0020` to `U+007E`;
/// `U+00A0` to `U+D7FF`; `U+E000` to `U+FFFD`; and `U+10000` to `U+10FFFF`.
///
/// `U+FFFE`, `U+FFFF` and every surrogate fall outside those ranges. A `char`
/// is a Unicode scalar value and cannot hold a surrogate; the ranges exclude
/// the surrogate block so the set can be read against the specification.
fn yaml_printable(character: char) -> bool {
    if matches!(character, '\t' | '\n' | '\r') {
        return true;
    }
    let code = u32::from(character);
    (0x20..=0x7E).contains(&code)
        || (0xA0..=0xD7FF).contains(&code)
        || (0xE000..=0xFFFD).contains(&code)
        || (0x1_0000..=0x10_FFFF).contains(&code)
}

/// Whether `value` is a plain scalar that resolves to itself in YAML 1.1 and
/// YAML 1.2.
///
/// The allowed alphabet is deliberately narrow: a letter, a digit, `_` or `/`
/// first, then letters, digits, spaces and `_ . / + ( ) -`. Inside that set the
/// only constructs a plain scalar can become are a null, a boolean, a number
/// or a date, and [`reads_as_other_type`] names those. Everything outside the
/// set is quoted instead, which covers the indicators (`- x`, `? x`, `: x`,
/// `'x`), a leading or trailing space, `#`, `: `, and the flow delimiters.
fn plain_is_safe(value: &str) -> bool {
    let Some(first) = value.chars().next() else {
        return false;
    };
    if !(first.is_ascii_alphanumeric() || first == '_' || first == '/') {
        return false;
    }
    if value.trim() != value {
        return false;
    }
    if !value
        .chars()
        .all(|character| character.is_ascii_alphanumeric() || " _./+()-".contains(character))
    {
        return false;
    }
    !reads_as_other_type(value)
}

/// Whether a plain scalar spelled `value` resolves to a non-string type in
/// YAML 1.1 or YAML 1.2.
fn reads_as_other_type(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "y" | "yes" | "n" | "no" | "true" | "false" | "on" | "off" | "null"
    ) {
        return true;
    }
    numeric_like(value)
}

/// Whether `value` is spelled like a YAML number or a date.
///
/// Wider than the schemas on purpose: `1-2-3` is a string in YAML, and quoting
/// it costs a pair of quotes, while missing a form the schemas resolve to a
/// number would silently change the type of the value the caller set.
fn numeric_like(value: &str) -> bool {
    if !value
        .chars()
        .next()
        .is_some_and(|character| character.is_ascii_digit())
    {
        return false;
    }
    let lower = value.to_ascii_lowercase();
    if let Some(digits) = lower.strip_prefix("0x") {
        return !digits.is_empty() && digits.chars().all(|c| c.is_ascii_hexdigit());
    }
    if let Some(digits) = lower.strip_prefix("0o") {
        return !digits.is_empty() && digits.chars().all(|c| matches!(c, '0'..='7' | '_'));
    }
    if let Some(digits) = lower.strip_prefix("0b") {
        return !digits.is_empty() && digits.chars().all(|c| matches!(c, '0' | '1' | '_'));
    }
    value
        .chars()
        .all(|character| character.is_ascii_digit() || "_.+-eE".contains(character))
}

/// Refuse a string that cannot be the inside of `[[...]]`.
fn check_target(target: &str) -> Result<(), Refusal> {
    if target.trim().is_empty() {
        return Err(Refusal::InvalidArgument {
            field: "target",
            detail: String::from("a wikilink names something"),
        });
    }
    if target
        .chars()
        .any(|character| matches!(character, '\n' | '\r' | '[' | ']'))
    {
        return Err(Refusal::InvalidArgument {
            field: "target",
            detail: format!("`{target}` cannot be the inside of a wikilink"),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_vault::index::SectionRef;
    use crate::replen_vault::parse::Value;
    use std::cell::{Cell, RefCell};
    use std::collections::BTreeMap;
    use std::error::Error;

    /// A store in memory, with the option to let a second writer in between
    /// the tool's read and its commit.
    struct Memory {
        notes: BTreeMap<NotePath, String>,
        interloper: Option<(NotePath, String)>,
        reads: Cell<usize>,
    }

    impl Memory {
        fn new(notes: &[(&str, &str)]) -> Result<Self, Box<dyn Error>> {
            let mut held = BTreeMap::new();
            for (path, source) in notes {
                held.insert(NotePath::parse(path)?, (*source).to_owned());
            }
            Ok(Self {
                notes: held,
                interloper: None,
                reads: Cell::new(0),
            })
        }

        fn snapshot(&self, path: &NotePath) -> Option<Snapshot> {
            self.notes
                .get(path)
                .map(|source| Snapshot::new(path.clone(), source.clone()))
        }

        fn source(&self, path: &NotePath) -> Option<&str> {
            self.notes.get(path).map(String::as_str)
        }

        /// How many times the store was read through [`Store::read`].
        fn reads(&self) -> usize {
            self.reads.get()
        }

        /// The next mutation on `path` first suffers the write another writer
        /// made, the way a real one would between the tool's read and commit.
        fn interpose(&mut self, path: &NotePath) {
            if let Some((at, source)) = self.interloper.clone()
                && &at == path
            {
                self.notes.insert(at, source);
                self.interloper = None;
            }
        }
    }

    impl Store for Memory {
        fn read(&self, path: &NotePath) -> Result<Option<Snapshot>, Refusal> {
            self.reads.set(self.reads.get() + 1);
            Ok(self.snapshot(path))
        }

        fn compare_and_write(
            &mut self,
            path: &NotePath,
            expected: &Precondition,
            after: &str,
        ) -> Result<Snapshot, Refusal> {
            self.interpose(path);
            let current = self.snapshot(path);
            if !expected.matches(current.as_ref()) {
                return Err(Refusal::Stale(Box::new(StaleState::new(
                    path.clone(),
                    expected.clone(),
                    current,
                    Draft::Note(after.to_owned()),
                ))));
            }
            self.notes.insert(path.clone(), after.to_owned());
            Ok(Snapshot::new(path.clone(), after.to_owned()))
        }

        fn compare_and_delete(
            &mut self,
            path: &NotePath,
            expected: &Precondition,
        ) -> Result<Snapshot, Refusal> {
            self.interpose(path);
            let current = self.snapshot(path);
            if !expected.matches(current.as_ref()) {
                return Err(Refusal::Stale(Box::new(StaleState::new(
                    path.clone(),
                    expected.clone(),
                    current,
                    Draft::Delete(path.clone()),
                ))));
            }
            let before = current.ok_or_else(|| Refusal::Missing { path: path.clone() })?;
            self.notes.remove(path);
            Ok(before)
        }

        fn compare_and_move(
            &mut self,
            from: &NotePath,
            expected: &Precondition,
            to: &NotePath,
        ) -> Result<Snapshot, Refusal> {
            self.interpose(from);
            let current = self.snapshot(from);
            if !expected.matches(current.as_ref()) {
                return Err(Refusal::Stale(Box::new(StaleState::new(
                    from.clone(),
                    expected.clone(),
                    current,
                    Draft::Move {
                        from: from.clone(),
                        to: to.clone(),
                    },
                ))));
            }
            let before = current.ok_or_else(|| Refusal::Missing { path: from.clone() })?;
            self.interpose(to);
            if self.notes.contains_key(to) {
                return Err(Refusal::Stale(Box::new(StaleState::new(
                    to.clone(),
                    Precondition::Absent,
                    self.snapshot(to),
                    Draft::Move {
                        from: from.clone(),
                        to: to.clone(),
                    },
                ))));
            }
            self.notes.remove(from);
            self.notes.insert(to.clone(), before.source().to_owned());
            Ok(Snapshot::new(to.clone(), before.source().to_owned()))
        }
    }

    /// What an authority allows.
    enum Policy {
        /// Every path is allowed.
        AllowAll,
        /// Every path is refused.
        DenyAll,
        /// One path is refused and every other path is allowed.
        Deny(NotePath),
    }

    /// An authority that records what it was asked and can refuse by path.
    struct Authority {
        calls: RefCell<Vec<(String, NotePath)>>,
        policy: Policy,
    }

    impl Authority {
        fn allowing() -> Self {
            Self {
                calls: RefCell::new(Vec::new()),
                policy: Policy::AllowAll,
            }
        }

        fn refusing() -> Self {
            Self {
                calls: RefCell::new(Vec::new()),
                policy: Policy::DenyAll,
            }
        }

        fn denying(path: NotePath) -> Self {
            Self {
                calls: RefCell::new(Vec::new()),
                policy: Policy::Deny(path),
            }
        }

        fn calls(&self) -> Vec<(String, NotePath)> {
            self.calls.borrow().clone()
        }
    }

    impl WriteAuthority for Authority {
        fn authorize(&self, action: &str, path: &NotePath, _effect: Effect) -> Result<(), Refusal> {
            self.calls
                .borrow_mut()
                .push((action.to_owned(), path.clone()));
            let allowed = match &self.policy {
                Policy::AllowAll => true,
                Policy::DenyAll => false,
                Policy::Deny(denied) => denied != path,
            };
            if allowed {
                Ok(())
            } else {
                let action = if action == VAULT_READ {
                    VAULT_READ
                } else {
                    VAULT_WRITE
                };
                Err(Refusal::Denied {
                    action,
                    path: path.clone(),
                    reason: String::from("the test policy denies this path"),
                })
            }
        }

        fn require_single_name(&self, _path: &NotePath) -> Result<(), Refusal> {
            Ok(())
        }
    }

    const SOURCE: &str = "---\ntitle: A\ntags:\n  - x\n---\n\nbody\n";

    fn path(text: &str) -> Result<NotePath, Box<dyn Error>> {
        Ok(NotePath::parse(text)?)
    }

    /// The hash a write to `store` must carry.
    fn hash_of(store: &Memory, note: &NotePath) -> Result<Precondition, Refusal> {
        let snapshot = store
            .read(note)?
            .ok_or_else(|| Refusal::Missing { path: note.clone() })?;
        Ok(Precondition::of(&snapshot))
    }

    /// Assert that `source`'s frontmatter holds `key` as the string `value`.
    ///
    /// The vault parser proves the write is still a note this crate reads. It
    /// is not an independent YAML check: it accepts `key: - x` and `key: yes`,
    /// which is how the round-one defect passed. The independent check is the
    /// checked-in fixture below, parsed by `PyYAML` in
    /// `python/tests/test_vault.py`; this helper only keeps the local tests
    /// honest about the vault's own view.
    fn assert_written_scalar(source: &str, key: &str, value: &str) -> Result<(), Box<dyn Error>> {
        let document = Document::parse(source)?;
        assert_eq!(
            document
                .frontmatter()
                .and_then(|frontmatter| frontmatter.scalar(key)),
            Some(value),
            "the vault parser disagrees about {source:?}"
        );
        Ok(())
    }

    /// A note whose frontmatter holds a quoted key, a block scalar and a block
    /// list, so the fixture below proves all three survive a merge.
    const ROUND_TRIP_SOURCE: &str =
        "---\n\"title\": Old\nsummary: |\n  one\n  two\ntags:\n  - a\n  - b\n---\nbody\n";

    /// Every scalar form the writer must produce, and the value a YAML reader
    /// must give back for it.
    ///
    /// The keys are the caller's, the values are the point: after `title` (a
    /// quoted existing key), each group is one class the writer has to get
    /// right. The indicators are quoted because a plain scalar cannot start
    /// with one; the typed forms are quoted because YAML 1.1 or 1.2 would
    /// resolve them to a null, a boolean, a number or a date; `0o` and `0b`
    /// are quoted because YAML 1.2 reads them as numbers; and the plain forms
    /// are written bare so the fixture proves the writer does not quote
    /// everything.
    const ROUND_TRIP_UPDATES: &[(&str, &str)] = &[
        ("title", "New"),
        ("indicator", "- x"),
        ("quote", "'x"),
        ("question", "? x"),
        ("colon", ": x"),
        ("padded", "  x"),
        ("hash", "a#b"),
        ("empty", ""),
        ("yes_word", "yes"),
        ("no_word", "no"),
        ("on_word", "on"),
        ("off_word", "off"),
        ("y_word", "y"),
        ("n_word", "n"),
        ("true_word", "true"),
        ("false_word", "FALSE"),
        ("null_word", "null"),
        ("tilde", "~"),
        ("date", "2024-01-01"),
        ("padded_number", "012"),
        ("hex", "0x1f"),
        ("float", "1.5"),
        ("octal", "0o17"),
        ("binary", "0b101"),
        ("plain", "plain text"),
        ("slash", "a/b"),
        ("dot", "a.b"),
        ("underscore", "__"),
        ("parens", "(a)"),
    ];

    fn updates(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect()
    }

    #[test]
    fn tools_annotation_read_returns_the_hash_a_write_must_carry() -> Result<(), Box<dyn Error>> {
        let note = path("public/a.md")?;
        let store = Memory::new(&[("public/a.md", SOURCE)])?;
        let authority = Authority::allowing();
        let tools = Tools::new(&authority);

        let snapshot = tools.note_read(&store, &note)?;

        assert_eq!(snapshot.path(), &note);
        assert_eq!(snapshot.source(), SOURCE);
        assert_eq!(snapshot.hash(), digest(SOURCE));
        assert_eq!(
            Precondition::of(&snapshot),
            Precondition::Hash(digest(SOURCE))
        );
        assert_eq!(
            authority.calls(),
            vec![(String::from(VAULT_READ), note)],
            "a read asks `vault.read` before it opens the note"
        );
        Ok(())
    }

    /// A read asks `vault.read` before it touches the store.
    ///
    /// The refusal is the feature: a denied read must not have opened the note,
    /// so `Memory::reads` is still zero. Deleting the `authorize` call in
    /// `note_read` makes this test return a snapshot and redden.
    #[test]
    fn tools_read_asks_vault_read_before_it_opens_the_note() -> Result<(), Box<dyn Error>> {
        let note = path("public/a.md")?;
        let store = Memory::new(&[("public/a.md", SOURCE)])?;
        let authority = Authority::refusing();
        let tools = Tools::new(&authority);

        match tools.note_read(&store, &note) {
            Err(Refusal::Denied {
                action,
                path: denied,
                ..
            }) => {
                assert_eq!(action, VAULT_READ);
                assert_eq!(denied, note);
            }
            other => return Err(format!("the read was not refused: {other:?}").into()),
        }
        assert_eq!(
            store.reads(),
            0,
            "the store was opened before the authority answered"
        );
        assert_eq!(authority.calls(), vec![(String::from(VAULT_READ), note)]);
        Ok(())
    }

    #[test]
    fn tools_create_marks_the_agent_origin_and_the_session() -> Result<(), Box<dyn Error>> {
        let note = path("public/a.md")?;
        let mut store = Memory::new(&[])?;
        let authority = Authority::allowing();
        let tools = Tools::new(&authority);

        let created = tools.note_create(&mut store, &note, SOURCE, "ses_42")?;
        let written = store
            .source(&note)
            .ok_or_else(|| String::from("the note was not written"))?;

        assert_eq!(written, created.source());
        assert_eq!(created.hash(), digest(written));
        assert!(
            written.starts_with("---\ntitle: A\ntags:\n  - x\n"),
            "the rest of the block moved: {written:?}"
        );
        let document = Document::parse(written)?;
        let frontmatter = document
            .frontmatter()
            .ok_or_else(|| String::from("the created note has no frontmatter"))?;
        assert_eq!(frontmatter.scalar("origin"), Some("agent"));
        assert_eq!(frontmatter.scalar("session"), Some("ses_42"));
        assert_eq!(frontmatter.scalar("title"), Some("A"));
        assert_eq!(frontmatter.list("tags"), vec!["x"]);
        assert_eq!(
            authority.calls(),
            vec![(String::from(VAULT_WRITE), note.clone())]
        );
        Ok(())
    }

    #[test]
    fn tools_create_gives_a_bare_source_a_frontmatter_block() -> Result<(), Box<dyn Error>> {
        let note = path("public/a.md")?;
        let mut store = Memory::new(&[])?;
        let authority = Authority::allowing();
        let tools = Tools::new(&authority);

        let created = tools.note_create(&mut store, &note, "# A\n\nbody  \n", "ses_1")?;

        assert_eq!(
            created.source(),
            "---\norigin: agent\nsession: ses_1\n---\n# A\n\nbody  \n"
        );
        Ok(())
    }

    #[test]
    fn tools_create_refuses_an_existing_note_without_losing_the_draft() -> Result<(), Box<dyn Error>>
    {
        let note = path("public/a.md")?;
        let old = "---\ntitle: Old\n---\nold\n";
        let mut store = Memory::new(&[("public/a.md", old)])?;
        let authority = Authority::allowing();
        let tools = Tools::new(&authority);

        let refused = match tools.note_create(&mut store, &note, "new\n", "ses_1") {
            Err(refusal) => refusal,
            Ok(snapshot) => {
                return Err(format!("the create was not refused: {}", snapshot.source()).into());
            }
        };

        match refused {
            Refusal::Stale(stale) => {
                assert_eq!(stale.path(), &note);
                assert_eq!(stale.expected(), &Precondition::Absent);
                assert_eq!(stale.current_hash(), Some(digest(old).as_str()));
                match stale.draft() {
                    Draft::Note(draft) => {
                        assert!(draft.contains("origin: agent"), "{draft}");
                        assert!(draft.contains("session: ses_1"), "{draft}");
                    }
                    other => {
                        return Err(format!("the refusal lost the draft: {other}").into());
                    }
                }
            }
            other => return Err(format!("wrong refusal: {other}").into()),
        }
        assert_eq!(
            store.source(&note),
            Some(old),
            "the old note was overwritten"
        );
        Ok(())
    }

    #[test]
    fn stale_write_refused_by_a_second_writer() -> Result<(), Box<dyn Error>> {
        let note = path("public/a.md")?;
        let mut store = Memory::new(&[("public/a.md", "v1\n")])?;
        let authority = Authority::allowing();
        let tools = Tools::new(&authority);

        // Two writers, both reading the same state before either writes.
        let first = tools.note_read(&store, &note)?;
        let second = tools.note_read(&store, &note)?;
        assert_eq!(first.hash(), second.hash(), "they read different states");

        let won = tools.note_update(&mut store, &note, &Precondition::of(&first), "v2 first\n")?;
        assert_eq!(won.source(), "v2 first\n");

        let lost = tools.note_update(&mut store, &note, &Precondition::of(&second), "v2 second\n");
        let stale = match lost {
            Err(Refusal::Stale(stale)) => stale,
            other => return Err(format!("the second write was not refused: {other:?}").into()),
        };
        assert_eq!(stale.path(), &note);
        assert_eq!(stale.expected(), &Precondition::of(&second));
        assert_eq!(stale.current_hash(), Some(won.hash()));
        assert_eq!(
            stale.draft(),
            &Draft::Note(String::from("v2 second\n")),
            "the loser must get back exactly what it was about to write"
        );
        assert_eq!(store.source(&note), Some("v2 first\n"));
        Ok(())
    }

    #[test]
    fn stale_write_refused_after_the_precheck() -> Result<(), Box<dyn Error>> {
        let note = path("public/a.md")?;
        let source = "## A\nold\n\n## B\nkeep\n";
        let mut store = Memory::new(&[("public/a.md", source)])?;
        let authority = Authority::allowing();
        let tools = Tools::new(&authority);

        let read = tools.note_read(&store, &note)?;
        // The section pre-check has passed; the second writer lands after it,
        // exactly in the window a read-then-write store would lose.
        let interloper = "## A\ntheirs\n\n## B\nkeep\n";
        store.interloper = Some((note.clone(), String::from(interloper)));

        let refused = tools.section_update(
            &mut store,
            &note,
            &Precondition::of(&read),
            &SectionRef::parse("public/a.md#a")?,
            "mine\n",
        );

        match refused {
            Err(Refusal::Stale(stale)) => {
                assert_eq!(stale.current_hash(), Some(digest(interloper).as_str()));
                match stale.draft() {
                    Draft::Note(draft) => {
                        assert!(draft.contains("## A\nmine"), "{draft}");
                    }
                    other => {
                        return Err(format!("the refusal lost the bytes: {other}").into());
                    }
                }
            }
            other => {
                return Err(format!("the write was not refused by the store: {other:?}").into());
            }
        }
        assert_eq!(
            store.source(&note),
            Some(interloper),
            "the second writer lost"
        );
        Ok(())
    }

    #[test]
    fn tools_section_update_preserves_every_other_byte() -> Result<(), Box<dyn Error>> {
        let note = path("public/a.md")?;
        let source = "---\nz: 1\na: 2\n---\n# One  \nfirst  \n\n## Two\nsecond\n\n### Three\nthird\n\n## Four\nfourth\n";
        let mut store = Memory::new(&[("public/a.md", source)])?;
        let authority = Authority::allowing();
        let tools = Tools::new(&authority);
        let expected = hash_of(&store, &note)?;

        let updated = tools.section_update(
            &mut store,
            &note,
            &expected,
            &SectionRef::parse("public/a.md#two")?,
            "changed two\n",
        )?;

        let prefix = "---\nz: 1\na: 2\n---\n# One  \nfirst  \n\n## Two\n";
        let suffix = "## Four\nfourth\n";
        assert!(
            updated.source().starts_with(prefix),
            "{:?}",
            updated.source()
        );
        assert!(updated.source().ends_with(suffix), "{:?}", updated.source());
        assert!(
            !updated.source().contains("second") && !updated.source().contains("third"),
            "the replaced section still holds its old text"
        );
        assert_eq!(updated.source(), format!("{prefix}changed two\n{suffix}"));
        Ok(())
    }

    #[test]
    fn tools_section_update_keeps_crlf_outside_the_section() -> Result<(), Box<dyn Error>> {
        let note = path("public/a.md")?;
        let mut store = Memory::new(&[("public/a.md", "# A\r\nold\r\n\r\n# B\r\nkeep\r\n")])?;
        let authority = Authority::allowing();
        let tools = Tools::new(&authority);

        let expected = hash_of(&store, &note)?;
        let updated = tools.section_update(
            &mut store,
            &note,
            &expected,
            &SectionRef::parse("public/a.md#a")?,
            "new\n",
        )?;

        assert_eq!(updated.source(), "# A\r\nnew\r\n# B\r\nkeep\r\n");
        Ok(())
    }

    #[test]
    fn tools_section_update_keeps_an_unterminated_note_unterminated() -> Result<(), Box<dyn Error>>
    {
        let note = path("public/a.md")?;
        let authority = Authority::allowing();
        let tools = Tools::new(&authority);

        // The last section of a note whose final line has no terminator: the
        // final terminator belongs to the note, so the edit must not add one.
        let mut store = Memory::new(&[("public/a.md", "# A\nold")])?;
        let expected = hash_of(&store, &note)?;
        let updated = tools.section_update(
            &mut store,
            &note,
            &expected,
            &SectionRef::parse("public/a.md#a")?,
            "new\n",
        )?;
        assert_eq!(updated.source(), "# A\nnew");

        // The same note with a terminated last line keeps exactly one.
        let mut store = Memory::new(&[("public/a.md", "# A\nold\n")])?;
        let expected = hash_of(&store, &note)?;
        let updated = tools.section_update(
            &mut store,
            &note,
            &expected,
            &SectionRef::parse("public/a.md#a")?,
            "new\n",
        )?;
        assert_eq!(updated.source(), "# A\nnew\n");

        // A section that is followed by another heading is terminated even
        // though the note itself is not, because the heading starts after it.
        let mut store = Memory::new(&[("public/a.md", "# A\nold\n# B\nkeep")])?;
        let expected = hash_of(&store, &note)?;
        let updated = tools.section_update(
            &mut store,
            &note,
            &expected,
            &SectionRef::parse("public/a.md#a")?,
            "new\n",
        )?;
        assert_eq!(updated.source(), "# A\nnew\n# B\nkeep");
        Ok(())
    }

    #[test]
    fn tools_section_update_refuses_an_anchor_the_note_does_not_have() -> Result<(), Box<dyn Error>>
    {
        let note = path("public/a.md")?;
        let mut store = Memory::new(&[("public/a.md", "# A\nold\n")])?;
        let authority = Authority::allowing();
        let tools = Tools::new(&authority);

        let expected = hash_of(&store, &note)?;
        let refused = tools.section_update(
            &mut store,
            &note,
            &expected,
            &SectionRef::parse("public/a.md#nope")?,
            "new\n",
        );

        assert!(
            matches!(refused, Err(Refusal::NoSuchSection { ref anchor, .. }) if anchor == "nope")
        );
        assert_eq!(store.source(&note), Some("# A\nold\n"));
        Ok(())
    }

    #[test]
    fn tools_section_update_refuses_a_stale_hash_with_the_section_draft()
    -> Result<(), Box<dyn Error>> {
        let note = path("public/a.md")?;
        let mut store = Memory::new(&[("public/a.md", "# A\nold\n")])?;
        let authority = Authority::allowing();
        let tools = Tools::new(&authority);

        let read = tools.note_read(&store, &note)?;
        tools.note_update(&mut store, &note, &Precondition::of(&read), "# A\ntheirs\n")?;

        let refused = tools.section_update(
            &mut store,
            &note,
            &Precondition::of(&read),
            &SectionRef::parse("public/a.md#a")?,
            "mine\n",
        );
        match refused {
            Err(Refusal::Stale(stale)) => {
                assert_eq!(stale.current_hash(), Some(digest("# A\ntheirs\n").as_str()));
                assert_eq!(
                    stale.draft(),
                    &Draft::Section {
                        anchor: String::from("a"),
                        body: String::from("mine\n"),
                    },
                    "a refusal before the edit is computed keeps the caller's payload"
                );
            }
            other => {
                return Err(format!("the stale section update was not refused: {other:?}").into());
            }
        }
        assert_eq!(store.source(&note), Some("# A\ntheirs\n"));
        Ok(())
    }

    #[test]
    fn tools_section_update_refuses_a_note_deleted_underneath() -> Result<(), Box<dyn Error>> {
        let note = path("public/a.md")?;
        let mut store = Memory::new(&[("public/a.md", "# A\nold\n")])?;
        let authority = Authority::allowing();
        let tools = Tools::new(&authority);

        let read = tools.note_read(&store, &note)?;
        tools.note_delete(&mut store, &note, &Precondition::of(&read))?;

        let refused = tools.section_update(
            &mut store,
            &note,
            &Precondition::of(&read),
            &SectionRef::parse("public/a.md#a")?,
            "mine\n",
        );
        match refused {
            Err(Refusal::Stale(stale)) => {
                assert_eq!(stale.current(), None);
                assert_eq!(stale.current_hash(), None);
            }
            other => {
                return Err(
                    format!("a deleted note was reported as something else: {other:?}").into(),
                );
            }
        }
        Ok(())
    }

    #[test]
    fn tools_frontmatter_update_keeps_unknown_keys() -> Result<(), Box<dyn Error>> {
        let note = path("public/a.md")?;
        let source = "---\ntitle: Old\n# pinned comment\nclaims: [replen-vault::Note]\nweird: {a: b}\nstatus: draft\n---\nbody\n";
        let mut store = Memory::new(&[("public/a.md", source)])?;
        let authority = Authority::allowing();
        let tools = Tools::new(&authority);

        let expected = hash_of(&store, &note)?;
        let updated = tools.frontmatter_update(
            &mut store,
            &note,
            &expected,
            &[
                (String::from("title"), String::from("New")),
                (String::from("session"), String::from("ses_9")),
            ],
        )?;

        let written = updated.source();
        assert!(written.contains("title: New\n"), "{written:?}");
        assert!(written.contains("# pinned comment\n"), "{written:?}");
        assert!(written.contains("weird: {a: b}\n"), "{written:?}");
        assert!(written.contains("status: draft\n"), "{written:?}");
        assert!(written.contains("session: ses_9\n"), "{written:?}");
        assert!(written.ends_with("---\nbody\n"), "{written:?}");

        let document = Document::parse(written)?;
        let frontmatter = document
            .frontmatter()
            .ok_or_else(|| String::from("the merged note has no frontmatter"))?;
        assert_eq!(frontmatter.scalar("title"), Some("New"));
        assert_eq!(frontmatter.scalar("status"), Some("draft"));
        assert_eq!(
            frontmatter.list("claims"),
            vec!["replen-vault::Note"],
            "the annotation changed the claim an anchor is keyed to"
        );
        assert_eq!(
            frontmatter.get("weird").map(Entry::value),
            Some(&Value::Other)
        );
        assert_eq!(
            frontmatter.entries().map(Entry::key).collect::<Vec<&str>>(),
            vec!["title", "claims", "weird", "status", "session"]
        );
        Ok(())
    }

    #[test]
    fn tools_frontmatter_update_creates_a_block_when_the_note_has_none()
    -> Result<(), Box<dyn Error>> {
        let note = path("public/a.md")?;
        let mut store = Memory::new(&[("public/a.md", "# A\n\nbody  \n")])?;
        let authority = Authority::allowing();
        let tools = Tools::new(&authority);

        let expected = hash_of(&store, &note)?;
        let updated = tools.frontmatter_update(
            &mut store,
            &note,
            &expected,
            &[(String::from("title"), String::from("A"))],
        )?;

        assert_eq!(updated.source(), "---\ntitle: A\n---\n# A\n\nbody  \n");
        Ok(())
    }

    #[test]
    fn tools_frontmatter_update_quotes_the_indicators_that_corrupt_a_plain_scalar()
    -> Result<(), Box<dyn Error>> {
        let note = path("public/a.md")?;
        let mut store = Memory::new(&[("public/a.md", "# A\n")])?;
        let authority = Authority::allowing();
        let tools = Tools::new(&authority);

        // Each of these was written unquoted before this round, and each of
        // these lines is rejected or re-read by a YAML reader: `- x` is a
        // sequence entry, `'x` opens a quote that never closes, `? x` and
        // `: x` are mapping indicators, and `  x` loses its leading space.
        for (value, line) in [
            ("- x", "title: \"- x\""),
            ("'x", "title: \"'x\""),
            ("? x", "title: \"? x\""),
            (": x", "title: \": x\""),
            ("  x", "title: \"  x\""),
        ] {
            let expected = hash_of(&store, &note)?;
            let updated = tools.frontmatter_update(
                &mut store,
                &note,
                &expected,
                &[(String::from("title"), String::from(value))],
            )?;
            assert!(
                updated.source().contains(&format!("{line}\n")),
                "{value:?} was written as {:?}",
                updated.source()
            );
            assert_written_scalar(updated.source(), "title", value)?;
        }
        Ok(())
    }

    #[test]
    fn tools_frontmatter_update_quotes_a_scalar_yaml_would_resolve_to_another_type()
    -> Result<(), Box<dyn Error>> {
        let note = path("public/a.md")?;
        let mut store = Memory::new(&[("public/a.md", "# A\n")])?;
        let authority = Authority::allowing();
        let tools = Tools::new(&authority);

        for value in [
            "yes",
            "no",
            "on",
            "off",
            "~",
            "null",
            "true",
            "FALSE",
            "2024-01-01",
            "012",
            "0x1f",
            "0o17",
            "0b101",
            "1.5",
        ] {
            let expected = hash_of(&store, &note)?;
            let updated = tools.frontmatter_update(
                &mut store,
                &note,
                &expected,
                &[(String::from("title"), String::from(value))],
            )?;
            assert_written_scalar(updated.source(), "title", value)?;
        }
        Ok(())
    }

    #[test]
    fn tools_frontmatter_update_refuses_a_value_it_cannot_write() -> Result<(), Box<dyn Error>> {
        let note = path("public/a.md")?;
        let mut store = Memory::new(&[("public/a.md", "# A\n")])?;
        let authority = Authority::allowing();
        let tools = Tools::new(&authority);
        let expected = hash_of(&store, &note)?;

        // A quote, a backslash, a tab or a line break would each need an
        // escape inside the double quotes the writer emits, and this crate has
        // no YAML library to prove the escaped form round-trips. The last four
        // are outside the set YAML calls printable: `char::is_control` is
        // false for both noncharacters, which is exactly how they were written
        // before this round, and PyYAML 6.0.3 refuses the note it produced
        // with `ReaderError: unacceptable character`.
        for value in [
            "a \"quote\"",
            "a\\backslash",
            "a\nline",
            "a\rline",
            "a\tline",
            "a\u{fffe}b",
            "a\u{ffff}b",
            "a\u{7f}b",
            "a\u{85}b",
        ] {
            let refused = tools.frontmatter_update(
                &mut store,
                &note,
                &expected,
                &[(String::from("title"), String::from(value))],
            );
            assert!(
                matches!(
                    refused,
                    Err(Refusal::InvalidArgument {
                        field: "updates",
                        ..
                    })
                ),
                "{value:?} was written"
            );
        }
        for key in ["- x", "yes", "2fa", "a b", "a:b", "a#b", ""] {
            let refused = tools.frontmatter_update(
                &mut store,
                &note,
                &expected,
                &[(String::from(key), String::from("x"))],
            );
            assert!(
                matches!(
                    refused,
                    Err(Refusal::InvalidArgument {
                        field: "updates",
                        ..
                    })
                ),
                "{key:?} was written as a key"
            );
        }
        assert_eq!(store.source(&note), Some("# A\n"));
        assert!(authority.calls().is_empty(), "a refusal asked for a write");
        Ok(())
    }

    #[test]
    fn tools_frontmatter_update_replaces_a_block_scalar_without_touching_its_neighbours()
    -> Result<(), Box<dyn Error>> {
        let note = path("public/a.md")?;
        let source = "---\ntitle: Old\nsummary: |\n  one\n  two\ntags:\n  - a\n  - b\n---\nbody\n";
        let mut store = Memory::new(&[("public/a.md", source)])?;
        let authority = Authority::allowing();
        let tools = Tools::new(&authority);

        // A different key's block scalar and block list survive byte for byte.
        let expected = hash_of(&store, &note)?;
        let updated = tools.frontmatter_update(
            &mut store,
            &note,
            &expected,
            &[(String::from("title"), String::from("New"))],
        )?;
        assert_eq!(
            updated.source(),
            "---\ntitle: New\nsummary: |\n  one\n  two\ntags:\n  - a\n  - b\n---\nbody\n"
        );

        // Replacing the block scalar itself removes its old continuation lines
        // and leaves the block list after it exactly where it was.
        let expected = hash_of(&store, &note)?;
        let updated = tools.frontmatter_update(
            &mut store,
            &note,
            &expected,
            &[(String::from("summary"), String::from("flat"))],
        )?;
        assert_eq!(
            updated.source(),
            "---\ntitle: New\nsummary: flat\ntags:\n  - a\n  - b\n---\nbody\n"
        );
        Ok(())
    }

    /// The bytes below are checked in because a Python test parses them with a
    /// real YAML parser. This test is the other half: the file must stay
    /// exactly what this writer emits, so the Python round trip cannot drift
    /// into parsing a fixture the emitter stopped producing.
    #[test]
    fn tools_frontmatter_update_emits_the_checked_in_yaml_round_trip() -> Result<(), Box<dyn Error>>
    {
        let note = path("public/a.md")?;
        let mut store = Memory::new(&[("public/a.md", ROUND_TRIP_SOURCE)])?;
        let authority = Authority::allowing();
        let tools = Tools::new(&authority);
        let expected = hash_of(&store, &note)?;

        let updated =
            tools.frontmatter_update(&mut store, &note, &expected, &updates(ROUND_TRIP_UPDATES))?;

        assert_eq!(
            updated.source(),
            include_str!("../tests/fixtures/emitted_frontmatter.md"),
            "the fixture `python/tests/test_vault.py` parses is no longer what the writer emits"
        );
        Ok(())
    }

    /// The same contract on a CRLF note: the reader splits on line breaks, so a
    /// frontmatter block it cannot read is a note the editor cannot read. The
    /// fixture is checked in with its carriage returns; `include_str!` keeps
    /// them.
    #[test]
    fn tools_frontmatter_update_emits_the_checked_in_crlf_round_trip() -> Result<(), Box<dyn Error>>
    {
        let note = path("public/a.md")?;
        let source = "---\r\ntitle: Old\r\nstatus: draft\r\n---\r\nbody\r\n";
        let mut store = Memory::new(&[("public/a.md", source)])?;
        let authority = Authority::allowing();
        let tools = Tools::new(&authority);
        let expected = hash_of(&store, &note)?;

        let updated = tools.frontmatter_update(
            &mut store,
            &note,
            &expected,
            &[(String::from("title"), String::from("New"))],
        )?;

        assert_eq!(
            updated.source(),
            include_str!("../tests/fixtures/emitted_frontmatter_crlf.md"),
            "the CRLF fixture `python/tests/test_vault.py` parses is no longer what the writer emits"
        );
        Ok(())
    }

    #[test]
    fn tools_link_and_unlink_change_only_the_link() -> Result<(), Box<dyn Error>> {
        let note = path("public/a.md")?;
        let mut store = Memory::new(&[("public/a.md", "first\nsecond\n")])?;
        let authority = Authority::allowing();
        let tools = Tools::new(&authority);

        let expected = hash_of(&store, &note)?;
        let linked = tools.note_link(&mut store, &note, &expected, "Other")?;
        assert_eq!(linked.source(), "first\nsecond\n[[Other]]\n");

        let expected = hash_of(&store, &note)?;
        let unlinked = tools.note_unlink(&mut store, &note, &expected, "Other")?;
        assert_eq!(unlinked.source(), "first\nsecond\n\n");

        // Only the link's bytes go; prose and the other link stay.
        let mut store = Memory::new(&[("public/a.md", "see [[Other|the other]] and [[Third]]\n")])?;
        let expected = hash_of(&store, &note)?;
        let unlinked = tools.note_unlink(&mut store, &note, &expected, "Other")?;
        assert_eq!(unlinked.source(), "see  and [[Third]]\n");
        Ok(())
    }

    #[test]
    fn tools_unlink_keeps_other_links_exactly_as_written() -> Result<(), Box<dyn Error>> {
        let note = path("public/a.md")?;
        let source = "[[ A ]] and [[B]] and [[B#X]] and `[[B]]` and ![[B]]\n";
        let mut store = Memory::new(&[("public/a.md", source)])?;
        let authority = Authority::allowing();
        let tools = Tools::new(&authority);
        let expected = hash_of(&store, &note)?;

        let unlinked = tools.note_unlink(&mut store, &note, &expected, "B")?;

        assert_eq!(
            unlinked.source(),
            "[[ A ]] and  and [[B#X]] and `[[B]]` and \n"
        );
        Ok(())
    }

    #[test]
    fn tools_unlink_refuses_a_note_that_does_not_link() -> Result<(), Box<dyn Error>> {
        let note = path("public/a.md")?;
        let mut store = Memory::new(&[("public/a.md", "nothing here\n")])?;
        let authority = Authority::allowing();
        let tools = Tools::new(&authority);

        let expected = hash_of(&store, &note)?;
        let refused = tools.note_unlink(&mut store, &note, &expected, "Other");

        assert!(matches!(
            refused,
            Err(Refusal::InvalidArgument {
                field: "target",
                ..
            })
        ));
        assert_eq!(store.source(&note), Some("nothing here\n"));
        Ok(())
    }

    #[test]
    fn tools_link_refuses_a_target_that_cannot_be_written() -> Result<(), Box<dyn Error>> {
        let note = path("public/a.md")?;
        let mut store = Memory::new(&[("public/a.md", "# A\n")])?;
        let authority = Authority::allowing();
        let tools = Tools::new(&authority);
        let expected = hash_of(&store, &note)?;

        for target in ["", "a]]b", "a\nb"] {
            let refused = tools.note_link(&mut store, &note, &expected, target);
            assert!(
                matches!(
                    refused,
                    Err(Refusal::InvalidArgument {
                        field: "target",
                        ..
                    })
                ),
                "{target:?} was written"
            );
        }
        assert_eq!(store.source(&note), Some("# A\n"));
        Ok(())
    }

    #[test]
    fn tools_move_requires_the_from_hash_and_an_empty_destination() -> Result<(), Box<dyn Error>> {
        let from = path("public/a.md")?;
        let occupied = path("public/b.md")?;
        let free = path("public/c.md")?;
        let mut store = Memory::new(&[("public/a.md", "a  \n"), ("public/b.md", "b\n")])?;
        let authority = Authority::allowing();
        let tools = Tools::new(&authority);

        let refused = tools.note_move(
            &mut store,
            &from,
            &Precondition::Hash(String::from("not-the-hash")),
            &free,
        );
        assert!(matches!(refused, Err(Refusal::Stale(_))));

        let expected = hash_of(&store, &from)?;
        let refused = tools.note_move(&mut store, &from, &expected, &occupied);
        match refused {
            Err(Refusal::Stale(stale)) => {
                assert_eq!(stale.path(), &occupied);
                assert_eq!(stale.expected(), &Precondition::Absent);
                assert_eq!(stale.current_hash(), Some(digest("b\n").as_str()));
            }
            other => return Err(format!("the occupied destination was written: {other:?}").into()),
        }

        let expected = hash_of(&store, &from)?;
        let moved = tools.note_move(&mut store, &from, &expected, &free)?;
        assert_eq!(moved.path(), &free);
        assert_eq!(moved.source(), "a  \n");
        assert_eq!(store.source(&from), None);
        assert_eq!(store.source(&occupied), Some("b\n"));
        assert_eq!(store.source(&free), Some("a  \n"));
        Ok(())
    }

    #[test]
    fn tools_delete_requires_the_hash() -> Result<(), Box<dyn Error>> {
        let note = path("public/a.md")?;
        let mut store = Memory::new(&[("public/a.md", "keep  \n")])?;
        let authority = Authority::allowing();
        let tools = Tools::new(&authority);

        let refused = tools.note_delete(
            &mut store,
            &note,
            &Precondition::Hash(String::from("not-the-hash")),
        );
        match refused {
            Err(Refusal::Stale(stale)) => {
                assert_eq!(stale.current_hash(), Some(digest("keep  \n").as_str()));
                assert_eq!(stale.draft(), &Draft::Delete(note.clone()));
            }
            other => return Err(format!("the note was deleted: {other:?}").into()),
        }
        assert_eq!(store.source(&note), Some("keep  \n"));

        let expected = hash_of(&store, &note)?;
        let deleted = tools.note_delete(&mut store, &note, &expected)?;
        assert_eq!(deleted.source(), "keep  \n");
        assert_eq!(store.source(&note), None);
        Ok(())
    }

    #[test]
    fn tools_a_precondition_is_required_for_every_update() -> Result<(), Box<dyn Error>> {
        let a = path("public/a.md")?;
        let b = path("public/b.md")?;
        let mut store = Memory::new(&[("public/a.md", "---\ntitle: A\n---\n# A\nold\n")])?;
        let authority = Authority::allowing();
        let tools = Tools::new(&authority);
        let absent = Precondition::Absent;

        let calls = vec![
            tools.note_update(&mut store, &a, &absent, "x\n"),
            tools.section_update(
                &mut store,
                &a,
                &absent,
                &SectionRef::parse("public/a.md#a")?,
                "x\n",
            ),
            tools.frontmatter_update(
                &mut store,
                &a,
                &absent,
                &[(String::from("title"), String::from("B"))],
            ),
            tools.note_link(&mut store, &a, &absent, "B"),
            tools.note_unlink(&mut store, &a, &absent, "B"),
            tools.note_move(&mut store, &a, &absent, &b),
            tools.note_delete(&mut store, &a, &absent),
        ];

        for refused in calls {
            match refused {
                Err(Refusal::InvalidArgument {
                    field: "expected", ..
                }) => {}
                other => return Err(format!("a write accepted `Absent`: {other:?}").into()),
            }
        }
        assert!(authority.calls().is_empty(), "a refusal asked for a write");
        Ok(())
    }

    #[test]
    fn tools_every_write_asks_the_broker_for_vault_write() -> Result<(), Box<dyn Error>> {
        let a = path("public/a.md")?;
        let b = path("public/b.md")?;
        let mut store = Memory::new(&[])?;

        // create
        let authority = Authority::allowing();
        let tools = Tools::new(&authority);
        tools.note_create(&mut store, &a, "# A\nold\n", "ses_1")?;
        assert_eq!(
            authority.calls(),
            vec![(String::from(VAULT_WRITE), a.clone())]
        );

        // update
        let authority = Authority::allowing();
        let tools = Tools::new(&authority);
        let expected = hash_of(&store, &a)?;
        tools.note_update(&mut store, &a, &expected, "# A\nnew\n")?;
        assert_eq!(
            authority.calls(),
            vec![(String::from(VAULT_WRITE), a.clone())]
        );

        // section update
        let authority = Authority::allowing();
        let tools = Tools::new(&authority);
        let expected = hash_of(&store, &a)?;
        tools.section_update(
            &mut store,
            &a,
            &expected,
            &SectionRef::parse("public/a.md#a")?,
            "section\n",
        )?;
        assert_eq!(
            authority.calls(),
            vec![(String::from(VAULT_WRITE), a.clone())]
        );

        // frontmatter update
        let authority = Authority::allowing();
        let tools = Tools::new(&authority);
        let expected = hash_of(&store, &a)?;
        tools.frontmatter_update(
            &mut store,
            &a,
            &expected,
            &[(String::from("title"), String::from("A"))],
        )?;
        assert_eq!(
            authority.calls(),
            vec![(String::from(VAULT_WRITE), a.clone())]
        );

        // link
        let authority = Authority::allowing();
        let tools = Tools::new(&authority);
        let expected = hash_of(&store, &a)?;
        tools.note_link(&mut store, &a, &expected, "B")?;
        assert_eq!(
            authority.calls(),
            vec![(String::from(VAULT_WRITE), a.clone())]
        );

        // unlink
        let authority = Authority::allowing();
        let tools = Tools::new(&authority);
        let expected = hash_of(&store, &a)?;
        tools.note_unlink(&mut store, &a, &expected, "B")?;
        assert_eq!(
            authority.calls(),
            vec![(String::from(VAULT_WRITE), a.clone())]
        );

        // move: both paths
        let authority = Authority::allowing();
        let tools = Tools::new(&authority);
        let expected = hash_of(&store, &a)?;
        tools.note_move(&mut store, &a, &expected, &b)?;
        assert_eq!(
            authority.calls(),
            vec![
                (String::from(VAULT_WRITE), a.clone()),
                (String::from(VAULT_WRITE), b.clone()),
            ]
        );

        // delete
        let authority = Authority::allowing();
        let tools = Tools::new(&authority);
        let expected = hash_of(&store, &b)?;
        tools.note_delete(&mut store, &b, &expected)?;
        assert_eq!(
            authority.calls(),
            vec![(String::from(VAULT_WRITE), b.clone())]
        );
        Ok(())
    }

    #[test]
    fn tools_a_denied_write_changes_nothing() -> Result<(), Box<dyn Error>> {
        let note = path("public/a.md")?;
        let to = path("public/b.md")?;
        let source = "---\ntitle: A\n---\n# A\nold\n";
        let mut store = Memory::new(&[("public/a.md", source)])?;
        let authority = Authority::refusing();
        let tools = Tools::new(&authority);
        let expected = hash_of(&store, &note)?;

        let refusals = vec![
            tools.note_update(&mut store, &note, &expected, "x\n"),
            tools.section_update(
                &mut store,
                &note,
                &expected,
                &SectionRef::parse("public/a.md#a")?,
                "x\n",
            ),
            tools.frontmatter_update(
                &mut store,
                &note,
                &expected,
                &[(String::from("title"), String::from("B"))],
            ),
            tools.note_link(&mut store, &note, &expected, "B"),
            tools.note_unlink(&mut store, &note, &expected, "B"),
            tools.note_move(&mut store, &note, &expected, &to),
            tools.note_delete(&mut store, &note, &expected),
        ];

        for refused in refusals {
            match refused {
                Err(Refusal::Denied { action, .. }) => assert_eq!(action, VAULT_WRITE),
                other => return Err(format!("a denied write was not refused: {other:?}").into()),
            }
        }
        assert_eq!(store.source(&note), Some(source));
        assert_eq!(store.source(&to), None);
        Ok(())
    }

    #[test]
    fn tools_a_denied_write_reads_nothing() -> Result<(), Box<dyn Error>> {
        let note = path("public/a.md")?;
        let to = path("public/b.md")?;
        let source = "---\ntitle: A\n---\n# A\nold\n";
        let mut store = Memory::new(&[("public/a.md", source)])?;
        let authority = Authority::refusing();
        let tools = Tools::new(&authority);
        // Computed without a store read, so any read counted below is the
        // tool's, not the fixture's.
        let expected = Precondition::Hash(digest(source));

        let refusals = vec![
            tools.note_create(&mut store, &note, "# A\n", "ses_1"),
            tools.note_update(&mut store, &note, &expected, "x\n"),
            tools.section_update(
                &mut store,
                &note,
                &expected,
                &SectionRef::parse("public/a.md#a")?,
                "x\n",
            ),
            tools.frontmatter_update(
                &mut store,
                &note,
                &expected,
                &[(String::from("title"), String::from("B"))],
            ),
            tools.note_link(&mut store, &note, &expected, "B"),
            tools.note_unlink(&mut store, &note, &expected, "B"),
            tools.note_move(&mut store, &note, &expected, &to),
            tools.note_delete(&mut store, &note, &expected),
        ];

        for refused in refusals {
            match refused {
                Err(Refusal::Denied { action, .. }) => assert_eq!(action, VAULT_WRITE),
                other => return Err(format!("a denied write was not refused: {other:?}").into()),
            }
        }
        assert_eq!(
            store.reads(),
            0,
            "a denied write read the note before the authority answered"
        );
        assert_eq!(store.source(&note), Some(source));
        assert_eq!(store.source(&to), None);
        Ok(())
    }

    #[test]
    fn tools_a_move_denied_only_on_the_destination_leaves_both_paths_untouched()
    -> Result<(), Box<dyn Error>> {
        let from = path("public/a.md")?;
        let to = path("public/b.md")?;
        let mut store = Memory::new(&[("public/a.md", "a  \n")])?;
        let authority = Authority::denying(to.clone());
        let tools = Tools::new(&authority);
        let expected = Precondition::Hash(digest("a  \n"));

        let refused = tools.note_move(&mut store, &from, &expected, &to);
        match refused {
            Err(Refusal::Denied { path, .. }) => assert_eq!(path, to),
            other => {
                return Err(format!("the destination refusal was not reported: {other:?}").into());
            }
        }
        assert_eq!(
            authority.calls(),
            vec![
                (String::from(VAULT_WRITE), from.clone()),
                (String::from(VAULT_WRITE), to.clone()),
            ],
            "the move must ask about both paths"
        );
        assert_eq!(store.reads(), 0, "a denied move read a note");
        assert_eq!(store.source(&from), Some("a  \n"));
        assert_eq!(store.source(&to), None);
        Ok(())
    }

    #[test]
    fn tools_a_move_denied_on_the_source_does_not_ask_about_the_destination()
    -> Result<(), Box<dyn Error>> {
        let from = path("public/a.md")?;
        let to = path("public/b.md")?;
        let mut store = Memory::new(&[("public/a.md", "a  \n")])?;
        let authority = Authority::denying(from.clone());
        let tools = Tools::new(&authority);
        let expected = Precondition::Hash(digest("a  \n"));

        let refused = tools.note_move(&mut store, &from, &expected, &to);
        match refused {
            Err(Refusal::Denied { path, .. }) => assert_eq!(path, from),
            other => {
                return Err(format!("the source refusal was not reported: {other:?}").into());
            }
        }
        assert_eq!(
            authority.calls(),
            vec![(String::from(VAULT_WRITE), from.clone())],
            "a source refusal must not ask about a path that does not change"
        );
        assert_eq!(store.reads(), 0, "a denied move read a note");
        assert_eq!(store.source(&from), Some("a  \n"));
        assert_eq!(store.source(&to), None);
        Ok(())
    }

    #[test]
    fn tools_a_stale_refusal_has_the_state_conflict_code() -> Result<(), Box<dyn Error>> {
        let note = path("public/a.md")?;
        let mut store = Memory::new(&[("public/a.md", "old\n")])?;
        let authority = Authority::allowing();
        let tools = Tools::new(&authority);
        let stale = Precondition::Hash(String::from("0000000000000000"));

        let refused = tools.note_delete(&mut store, &note, &stale);
        match refused {
            Err(refusal @ Refusal::Stale(_)) => {
                assert_eq!(refusal.code(), STALE_STATE);
                assert_eq!(refusal.code(), "state.conflict");
            }
            other => return Err(format!("the stale delete was not refused: {other:?}").into()),
        }
        Ok(())
    }
}
