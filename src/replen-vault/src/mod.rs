//! The Obsidian-format vault: layout, parser, renderer and report.
//!
//! # What this crate is for
//!
//! The vault is Markdown in git and it is the source of truth; the index built
//! from it is derived and disposable (ADR-0006). Two consequences follow, and
//! this crate exists to keep them:
//!
//! 1. **Nothing is written back into a note.** Reading a note is
//!    [`parse::Document::parse`], which takes a `&str` and touches no
//!    filesystem. There is no cache, no hash, no timestamp and no status field
//!    written into a note, because a tool that records its own opinion in a
//!    note turns prose into a merge conflict and makes the git history of the
//!    prose untrustworthy. The functions here that write a note's bytes are
//!    [`Note::write_normalized`], [`Note::write_raw`] and the compare-and-swap
//!    in [`store::DiskStore`]. The first writes the canonical form, the second
//!    writes the bytes it holds, and the third writes the exact bytes a tool
//!    computed after proving they replace what the caller read.
//! 2. **Parsing and rendering is byte-exact.** A note parsed and rendered again
//!    is the same bytes: frontmatter key order, comments, CRLF, trailing
//!    whitespace, a missing final newline. A parser that normalises silently
//!    rewrites a user's files on the first edit, and their diff becomes
//!    unreadable.
//!
//! The *normalised* form exists, and it is a different call:
//! [`Note::render_normalized`] sorts frontmatter keys, strips trailing
//! whitespace outside fenced code, and ends the file with one newline. It is
//! what the tool writes when it writes, never what it writes back after
//! reading. It has one documented limit: a frontmatter value the parser does
//! not model - a nested map, a block scalar - is emitted verbatim, so such a
//! note comes back half normalised. [`parse::Document::unmodelled`] names those
//! keys so a caller can refuse the note rather than write a file whose two
//! halves moved for different reasons.
//!
//! # The Obsidian format is the dependency
//!
//! The format is mandatory and the application is optional: this crate parses
//! and writes frontmatter, headings with stable slugs, wikilinks (with aliases,
//! heading anchors and block anchors), embeds, tags, callouts, code fences and
//! block ids, and needs no Obsidian to do it. A note stays readable without the
//! harness, which is the point.
//!
//! # Layout
//!
//! ```text
//! <workspace>/.replen/vault/
//!   public/    visibility: public   - may be exported
//!   internal/  visibility: internal - stays in the workspace
//!   _meta/     visibility: meta     - the vault's own scaffolding
//! ```
//!
//! A note's visibility comes from its frontmatter and is validated against its
//! folder; a disagreement is reported, never resolved silently
//! ([`VaultReport`]). A note outside the three folders is unfiled and no rule
//! applies to it.
//!
//! # The index
//!
//! [`NoteIndex`] reads every note once and holds what a query needs: the path,
//! the title, the frontmatter, the headings with their anchors, the body hash,
//! the mtime, the visibility, the category, the doc kind, the tags as labels,
//! and the resolved link graph ([`LinkGraph`]: outgoing links, backlinks,
//! broken links and orphans). It writes that to the derived graph through one
//! [`crate::replen_graph::Snapshot`], so a rebuild and an incremental update cannot
//! disagree. It never writes a note.
//!
//! A note that writes the same link twice is **one** graph row: the row is a
//! link target, so `[[b]]` in the introduction and `[[b]]` in the conclusion are
//! one fact written twice. The two occurrences stay in [`LinkGraph`] with their
//! lines, which is where a backlink reads the line from, and the batch
//! deduplicates before the graph sees it.
//!
//! # Publication is a separate artifact
//!
//! A note in `public/` may be exported; nothing is exported automatically
//! (`SPEC.md` section 4, rung 5). [`export::PublicExport`] materialises the
//! public subset - the notes, the symbols they claim, the edges between them -
//! as an artifact of its own, copied from the vault with a content hash and a
//! source commit per build. It is not a view over the index: delete the index
//! and the artifact is unchanged. The folder and the frontmatter select the
//! notes; [`PublicAllowlist`] is a gate rather than a third selection, naming
//! the categories an exported note may declare and the symbols one may claim,
//! so a note with neither is exported under an empty allowlist. The leak checks
//! refuse the whole export with the exact id, path, key, category or link that
//! would have escaped.
//!
//! # Hygiene
//!
//! [`hygiene::VaultHygiene`] is the report behind vault maintenance: broken
//! links, claims nothing answers to, links the code moved out from under,
//! missing visibility declarations, notes with no claim, symbols with no note,
//! orphans, and exemptions with no review date. It takes an index, a symbol map
//! and the policy's exemptions as values, so the same inputs answer the same
//! report on any machine.
//!
//! # Example
//!
//! ```no_run
//! use replen_base::replen_vault::Vault;
//!
//! let vault = Vault::discover(std::path::Path::new("."))?;
//! let report = vault.report()?;
//! print!("{}", report.render());
//! # Ok::<(), replen_base::replen_vault::VaultError>(())
//! ```
//!
//! # Example: the round trip
//!
//! ```
//! use replen_base::replen_vault::{Note, NotePath, parse::Document};
//!
//! let source = "---\ntitle: A\n---\n\nSee [[B#A heading]].\n";
//! let document = Document::parse(source)?;
//! assert_eq!(document.render(), source);
//!
//! let note = Note::parse(NotePath::parse("public/a.md")?, source.to_owned())?;
//! assert_eq!(note.render(), source);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

#![deny(missing_docs)]

pub mod error;
pub mod export;
pub mod hygiene;
pub mod index;
pub mod layout;
pub mod links;
pub mod note;
pub mod parse;
pub mod report;
pub mod store;
pub mod symbols;
pub mod tools;

pub use error::{NoteDefect, PathDefect, VaultError};
pub use export::{
    ExportDefect, ExportFile, ExportManifest, ExportTarget, INTERNAL_MARKER, Leak, MANIFEST,
    ManifestEntry, PublicAllowlist, PublicEdge, PublicExport, PublicSymbol,
};
pub use hygiene::{Exemption, StaleLink, StaleReason, VaultHygiene};
pub use index::{
    Claim, IndexError, IndexedNote, KIND_LABEL, LabelClaim, NoteIndex, SectionDefect, SectionRef,
    Update, Vocabulary, VocabularyDefect,
};
pub use layout::{Vault, Visibility};
pub use links::{
    Backlink, BrokenLink, HeadingRef, LinkGraph, LinkNote, LinkProblem, LinkSite, Outgoing,
};
pub use note::{Note, NotePath};
pub use parse::{
    Blank, Block, BlockId, Callout, Document, Entry, Fence, Frontmatter, Heading, Inline,
    InlineSite, Line, Node, Paragraph, Rule, Value, Wikilink,
};
pub use report::{VaultReport, VisibilityMismatch};
pub use store::{BrokerAuthority, DiskStore, LOCK_FILE, TEMP_PREFIX, TEMP_SUFFIX};
pub use symbols::{
    CodeSymbol, DanglingClaim, IdentityChange, NoteSymbols, ResolutionMethod, SymbolAnchor,
    SymbolClaim, SymbolLink, SymbolMap, SymbolNote, SymbolNotes, SymbolProblem, UnmappedReason,
};
