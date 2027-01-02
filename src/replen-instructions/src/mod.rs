//! AGENTS.md import and instruction precedence.
//!
//! `AGENTS.md` and `CLAUDE.md` are instruction sources, not prompt text. This
//! crate parses them - and a vault instruction note - into nodes, keeps one
//! index of them, and renders the prompt in the precedence order `SPEC.md`
//! section 5 states. Three properties are the whole of it:
//!
//! 1. **A section is a node with an identity.** [`InstructionId`] is
//!    `<document>#<heading-slug>`, so a vault note can name one section of
//!    `AGENTS.md` and leave the rest of the file in the prompt.
//! 2. **Supersession is declared and recorded.** A vault note writes
//!    `supersedes: <id>`; [`precedence::assemble`] excludes the target and
//!    returns a [`Supersession`] for every declaration, applied or refused.
//!    Safety and system text is never excluded, and the refusal is recorded.
//! 3. **The imported hash is visible.** Every document and every section
//!    carries a blake3, and [`precedence::Assembled::sources`] names each
//!    document the prompt was built from with its hash and its priority, so a
//!    run can say which imported bytes it ran under.
//!
//! # The precedence ladder
//!
//! Highest first: safety and system, project vault instructions, project
//! `AGENTS.md`, workspace vault, global vault, global `AGENTS.md`, `CLAUDE.md`
//! equivalents. [`Priority`] is the ladder, [`Priority::of`] is the total
//! mapping from origin and scope onto it, and skill instructions are not on it:
//! they are additive and appended last, which is the type-level reason none of
//! them can displace a safety rule.
//!
//! # Editing and deleting
//!
//! [`Imported::index`] replaces the document at its path, so an edit reindexes
//! it rather than appending a second copy. [`Imported::remove`] drops a deleted
//! file and its sections, and reports whether there was one.
//!
//! ```no_run
//! use replen_base::replen_instructions::{Imported, Origin, Scope, assemble};
//!
//! let mut imported = Imported::new();
//! imported.index(
//!     "AGENTS.md",
//!     std::fs::read_to_string("AGENTS.md")?.as_str(),
//!     Origin::AgentsMd,
//!     Scope::Project,
//! );
//! let prompt = assemble(&imported, &[]);
//! println!("{}", prompt.text());
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

#![deny(missing_docs)]

pub mod import;
pub mod instruction;
pub mod precedence;

pub use import::Imported;
pub use instruction::{Document, InstructionId, KIND_LABEL, Origin, Priority, Scope, Section};
pub use precedence::{Assembled, Source, Supersession, assemble};
