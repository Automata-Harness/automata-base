//! The public export: the only way knowledge leaves the workspace.
//!
//! # A publication boundary, not a query flag
//!
//! `SPEC.md` section 4 makes public publication a human decision (rung 5), and
//! this crate's layout says a note in `public/` *may* be exported. `may` is not
//! `is`: an exporter that trusted the folder alone would publish a note its
//! author marked internal, and one that trusted the frontmatter alone would
//! publish a note the folder says stays here. [`PublicExport`] therefore
//! requires both declarations to agree, and treats everything else as internal.
//!
//! The result is a **separate artifact**: [`PublicExport`] owns the note bytes
//! it copied, the public symbol keys it found and the edges between them, and
//! it holds no row of the index or the graph. Delete the index and the export
//! is still the export; that is the difference between a materialised subset
//! and a filtered view.
//!
//! # The allowlist is the selection rule
//!
//! Which notes are exported is decided by an allowlist and never a denylist:
//!
//! 1. the note's folder is `public/`, and
//! 2. its frontmatter declares `visibility: public`.
//!
//! Those two select. Two more are gates rather than selections: a declared
//! category that is not on [`PublicAllowlist`], or a claim that resolves to a
//! symbol that is not, refuses the whole export instead of quietly dropping
//! the note. Dropping it would publish a note whose text still names the thing
//! it is not allowed to name; refusing is the only answer that keeps the
//! artifact honest about what it left out.
//!
//! An empty [`PublicAllowlist`] is a legitimate value and the strict one: a
//! note that declares a category or claims a symbol cannot be exported until a
//! human adds it. That is the point of an allowlist - the default is "no".
//!
//! # The leak checks, and what each names
//!
//! Selection is not enough: an allowlisted note can still quote something it
//! was not meant to. Each leak is deterministic and names the exact file and
//! the exact evidence.
//!
//! | Check | What it refuses | [`Leak`] |
//! |---|---|---|
//! | internal note id | an internal note's frontmatter `id` value | [`Leak::InternalNoteId`] |
//! | internal path | an internal note's path or stem in the text | [`Leak::InternalPath`] |
//! | private symbol key | a catalog symbol key not on the allowlist | [`Leak::PrivateSymbol`] |
//! | internal category | a category not on the allowlist | [`Leak::InternalCategory`] |
//! | secret pattern | a key-shaped token, a private-key block, a bearer token | [`Leak::Secret`] |
//! | internal marker | the literal `<!-- ai:internal -->` | [`Leak::InternalMarker`] |
//! | internal link | a wikilink that resolves to a note not exported | [`Leak::InternalLink`] |
//!
//! The internal-link check is the one the export exists for. A public note that
//! says `[[the-private-note]]` would publish the note's name and tell the
//! reader where the rest of it is; [`Leak::InternalLink`] carries the link as
//! it was written, its line, and the note it landed on.
//!
//! # What the checks can and cannot see
//!
//! Everything here is a string check against material the crate already read,
//! so its reach is stated rather than implied:
//!
//! - The private-symbol scan looks for a symbol's qualified human key and its
//!   SCIP identity. A bare identifier is not a key the vault can address
//!   unambiguously, so it is not scanned; a *claim* to a bare key is still
//!   checked structurally, through [`crate::replen_vault::symbols::SymbolMap`].
//! - A secret is one of six shapes, named in [`Leak::Secret`]. A secret of
//!   another shape is not caught. This is a guardrail against accident, like
//!   the REPL import policy; [`crate::replen_vault::PublicExport`] is not a boundary that
//!   survives an author who wants to publish a secret.
//! - An internal note id is matched as a substring, so a short id that is also
//!   an ordinary word makes the export refuse. That direction is the safe one:
//!   the fix is renaming the id, not teaching the check to guess.
//!
//! # The manifest makes the artifact reproducible
//!
//! [`PublicExport::manifest`] records the source commit and one content hash
//! per exported file, and [`ExportManifest::render`] prints it in a fixed
//! order under [`MANIFEST`]. Two builds over the same commit and the same
//! bytes render the same manifest; a rebuild after an edit renders a different
//! hash for exactly the file that changed. The hash is
//! [`crate::replen_graph::schema::digest`], the tree's change detector (FNV-1a 64,
//! sixteen hex digits): it answers "did this text change", which is all a
//! published artifact needs, and it is not a signature.
//!
//! # The artifact is written outside the vault
//!
//! [`PublicExport::write`] materialises the artifact under a caller-supplied
//! directory: one file per note at its vault-relative path, then [`MANIFEST`]
//! beside them. An output directory inside the source vault is refused with
//! [`ExportDefect::InsideVault`] before a byte is written, because publishing
//! beside the notes would put a second copy of a note in the vault and touch
//! the source's mtime - the one write this crate exists not to make. The
//! artifact is a separate tree by construction, not by convention.
//!
//! [`crate::replen_graph::schema::digest`]: crate::replen_graph::schema::digest

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use crate::replen_graph::schema::digest;

use crate::replen_vault::error::VaultError;
use crate::replen_vault::index::{IndexedNote, NoteIndex};
use crate::replen_vault::layout::Vault;
use crate::replen_vault::layout::Visibility;
use crate::replen_vault::note::NotePath;
use crate::replen_vault::symbols::{SymbolLink, SymbolMap};

/// The literal marker that says a passage is internal, whatever folder the
/// note is in.
pub const INTERNAL_MARKER: &str = "<!-- ai:internal -->";

/// The file name the rendered manifest is published under, beside the notes.
pub const MANIFEST: &str = "MANIFEST";

/// What a public note may declare or claim, by name.
///
/// A category is a frontmatter `category` or a `#category/<name>` tag; a symbol
/// is a human key (`Graph::open`) or a SCIP identity. Both sets start empty and
/// a human adds to them, because the export's default has to be "no".
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PublicAllowlist {
    categories: BTreeSet<String>,
    symbols: BTreeSet<String>,
}

impl PublicAllowlist {
    /// An allowlist that permits nothing.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The same allowlist, permitting `category`.
    #[must_use]
    pub fn category(mut self, category: impl Into<String>) -> Self {
        self.categories.insert(category.into());
        self
    }

    /// The same allowlist, permitting `symbol`.
    #[must_use]
    pub fn symbol(mut self, symbol: impl Into<String>) -> Self {
        self.symbols.insert(symbol.into());
        self
    }

    /// Whether `category` may be published.
    #[must_use]
    pub fn allows_category(&self, category: &str) -> bool {
        self.categories.contains(category)
    }

    /// Whether `symbol` may be published.
    #[must_use]
    pub fn allows_symbol(&self, symbol: &str) -> bool {
        self.symbols.contains(symbol)
    }

    /// The permitted categories, in name order.
    pub fn categories(&self) -> impl Iterator<Item = &str> {
        self.categories.iter().map(String::as_str)
    }

    /// The permitted symbols, in name order.
    pub fn symbols(&self) -> impl Iterator<Item = &str> {
        self.symbols.iter().map(String::as_str)
    }
}

/// One note in the exported artifact, with its bytes and their hash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportFile {
    path: NotePath,
    content: String,
    hash: String,
}

impl ExportFile {
    /// The note's vault-relative path, which is its identity in the artifact.
    #[must_use]
    pub const fn path(&self) -> &NotePath {
        &self.path
    }

    /// The note's bytes, exactly as the vault holds them.
    #[must_use]
    pub fn content(&self) -> &str {
        &self.content
    }

    /// The content hash of the bytes.
    #[must_use]
    pub fn hash(&self) -> &str {
        &self.hash
    }
}

/// One file's line in the manifest.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ManifestEntry {
    path: NotePath,
    hash: String,
}

impl ManifestEntry {
    /// The file.
    #[must_use]
    pub const fn path(&self) -> &NotePath {
        &self.path
    }

    /// The content hash the file was copied with.
    #[must_use]
    pub fn hash(&self) -> &str {
        &self.hash
    }
}

/// What a published artifact records about how it was made.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ExportManifest {
    source_commit: String,
    entries: Vec<ManifestEntry>,
}

impl ExportManifest {
    /// The commit the vault was read at.
    #[must_use]
    pub fn source_commit(&self) -> &str {
        &self.source_commit
    }

    /// One entry per exported file, in path order.
    #[must_use]
    pub fn entries(&self) -> &[ManifestEntry] {
        &self.entries
    }

    /// The manifest as the plain text the artifact carries.
    ///
    /// The order is fixed - the commit, the count, then one `<hash>  <path>`
    /// per file, sorted by path - so two builds of the same commit are the
    /// same bytes. There is no timestamp: a manifest that recorded *when* it
    /// ran would make two checkouts of one commit disagree, and the fact to
    /// preserve is the content, not the moment.
    #[must_use]
    pub fn render(&self) -> String {
        let mut out = format!(
            "source-commit: {}\nfiles: {}\n",
            self.source_commit,
            self.entries.len()
        );
        for entry in &self.entries {
            let _ = writeln!(out, "{}  {}", entry.hash, entry.path);
        }
        out
    }
}

/// One symbol the artifact publishes, and the declaration text that came with
/// it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct PublicSymbol {
    key: String,
    signature: Option<String>,
}

impl PublicSymbol {
    /// The symbol's human key, as a note addresses it.
    #[must_use]
    pub fn key(&self) -> &str {
        &self.key
    }

    /// The declaration text, when the catalog recorded one.
    #[must_use]
    pub fn signature(&self) -> Option<&str> {
        self.signature.as_deref()
    }
}

/// What a public edge points at.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum ExportTarget {
    /// Another exported note.
    Note(NotePath),
    /// A public symbol, by human key.
    Symbol(String),
}

/// One edge between two things the artifact publishes.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct PublicEdge {
    from: NotePath,
    to: ExportTarget,
}

impl PublicEdge {
    /// The exported note the edge starts at.
    #[must_use]
    pub const fn from(&self) -> &NotePath {
        &self.from
    }

    /// What the edge points at.
    #[must_use]
    pub const fn to(&self) -> &ExportTarget {
        &self.to
    }
}

/// One deterministic reason an export was refused.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Leak {
    /// An internal note's frontmatter `id` appears in an exported file.
    InternalNoteId {
        /// The exported note that carries it.
        note: NotePath,
        /// The internal note's id.
        id: String,
    },
    /// An internal note's path appears in an exported file.
    InternalPath {
        /// The exported note that carries it.
        note: NotePath,
        /// The note the path names.
        path: NotePath,
    },
    /// A catalog symbol key that is not on the allowlist appears in an
    /// exported file or claim.
    PrivateSymbol {
        /// The exported note that carries it.
        note: NotePath,
        /// The symbol key.
        key: String,
    },
    /// A category that is not on the allowlist is declared by an exported
    /// note.
    InternalCategory {
        /// The exported note.
        note: NotePath,
        /// The category.
        category: String,
    },
    /// A secret-shaped token appears at `line`.
    Secret {
        /// The exported note that carries it.
        note: NotePath,
        /// The line, 1-based.
        line: usize,
        /// The shape the token matched, such as `aws-access-key`.
        rule: &'static str,
    },
    /// The internal marker appears at `line`.
    InternalMarker {
        /// The exported note that carries it.
        note: NotePath,
        /// The line, 1-based.
        line: usize,
    },
    /// A wikilink resolves to a note that is not exported.
    InternalLink {
        /// The exported note that writes the link.
        note: NotePath,
        /// The line, 1-based.
        line: usize,
        /// The link exactly as written, `[[...]]` included.
        written: String,
        /// The note it resolves to.
        target: NotePath,
    },
}

impl core::fmt::Display for Leak {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::InternalNoteId { note, id } => write!(
                formatter,
                "{note}: internal note id `{id}` appears in the exported text"
            ),
            Self::InternalPath { note, path } => write!(
                formatter,
                "{note}: internal path `{path}` appears in the exported text"
            ),
            Self::PrivateSymbol { note, key } => write!(
                formatter,
                "{note}: private symbol `{key}` is not on the public allowlist"
            ),
            Self::InternalCategory { note, category } => write!(
                formatter,
                "{note}: internal category `{category}` is not on the public allowlist"
            ),
            Self::Secret { note, line, rule } => {
                write!(formatter, "{note}:{line}: secret-shaped text (`{rule}`)")
            }
            Self::InternalMarker { note, line } => write!(
                formatter,
                "{note}:{line}: internal marker `{INTERNAL_MARKER}`"
            ),
            Self::InternalLink {
                note,
                line,
                written,
                target,
            } => write!(
                formatter,
                "{note}:{line}: {written} resolves to {target}, which is not exported"
            ),
        }
    }
}

/// Why an export could not be produced.
#[derive(Debug)]
pub enum ExportDefect {
    /// The vault could not be read.
    Vault(VaultError),
    /// The subset would publish internal material. Every leak is listed.
    Leaked {
        /// The reasons, in a deterministic order.
        leaks: Vec<Leak>,
    },
    /// The caller named no source commit.
    MissingCommit,
    /// The output directory is inside the vault.
    ///
    /// A public artifact is a separate tree; writing it into the vault would
    /// put a second copy of a note beside the note and touch the source's
    /// mtime, which is the one thing this crate never does.
    InsideVault {
        /// The output directory, made absolute.
        path: PathBuf,
    },
    /// A directory or file of the artifact could not be written.
    Write {
        /// The path that failed.
        path: PathBuf,
        /// The operating system's reason.
        source: std::io::Error,
    },
}

impl core::fmt::Display for ExportDefect {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Vault(error) => write!(formatter, "{error}"),
            Self::Leaked { leaks } => {
                let _ = write!(
                    formatter,
                    "the export would publish {} internal thing(s):",
                    leaks.len()
                );
                for leak in leaks {
                    let _ = write!(formatter, "\n  {leak}");
                }
                Ok(())
            }
            Self::MissingCommit => formatter.write_str(
                "a public export needs the commit it was read at; without one the manifest \
                 cannot reproduce the artifact",
            ),
            Self::InsideVault { path } => write!(
                formatter,
                "{} is inside the vault; a public artifact is written to a separate tree",
                path.display()
            ),
            Self::Write { path, source } => {
                write!(formatter, "cannot write {}: {source}", path.display())
            }
        }
    }
}

impl std::error::Error for ExportDefect {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Vault(error) => Some(error),
            Self::Write { source, .. } => Some(source),
            Self::Leaked { .. } | Self::MissingCommit | Self::InsideVault { .. } => None,
        }
    }
}

impl From<VaultError> for ExportDefect {
    fn from(error: VaultError) -> Self {
        Self::Vault(error)
    }
}

/// A public-only subset of the vault, materialised and checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicExport {
    source_commit: String,
    source_root: PathBuf,
    files: Vec<ExportFile>,
    symbols: Vec<PublicSymbol>,
    edges: Vec<PublicEdge>,
}

impl PublicExport {
    /// Materialise the public subset of `vault`.
    ///
    /// `index` selects the notes and answers their links and categories;
    /// `symbols` answers the symbol claims. Both must describe the same vault
    /// reading - the ordinary construction is [`NoteIndex::build_in`] and then
    /// [`SymbolMap::build`] over [`crate::replen_vault::symbols::SymbolNote::from`] for each
    /// row - and this function does not check that they agree, because two
    /// readings that disagree are a caller defect that would report as a leak
    /// or a silence.
    ///
    /// Every exported file's bytes are copied from the vault, not borrowed
    /// from the index: the artifact owns its content and outlives both.
    ///
    /// # Errors
    ///
    /// Returns [`ExportDefect::MissingCommit`] when `source_commit` is blank,
    /// [`ExportDefect::Leaked`] with every finding when the subset would
    /// publish internal material, and [`ExportDefect::Vault`] when a note
    /// cannot be read.
    pub fn build(
        vault: &Vault,
        index: &NoteIndex,
        symbols: &SymbolMap,
        allowlist: &PublicAllowlist,
        source_commit: &str,
    ) -> Result<Self, ExportDefect> {
        if source_commit.trim().is_empty() {
            return Err(ExportDefect::MissingCommit);
        }

        let public: BTreeSet<NotePath> = index
            .notes()
            .iter()
            .filter(|note| is_public(note))
            .map(|note| note.path().clone())
            .collect();
        let internal = InternalMaterial::of(index, &public);
        let private = private_spellings(symbols, allowlist);

        let mut files: Vec<ExportFile> = Vec::new();
        let mut leaks: Vec<Leak> = Vec::new();
        let mut published: BTreeMap<String, Option<String>> = BTreeMap::new();
        let mut edges: BTreeSet<PublicEdge> = BTreeSet::new();

        for path in &public {
            let note = vault.read(path)?;
            let content = note.source();
            files.push(ExportFile {
                path: path.clone(),
                content: content.to_owned(),
                hash: digest(content),
            });

            let Some(row) = index.note(path) else {
                continue;
            };
            check_categories(row, allowlist, &mut leaks);
            scan_content(&mut leaks, path, content, &internal, &private);

            for outgoing in index.outgoing(path) {
                let Some(target) = &outgoing.to else {
                    continue;
                };
                if public.contains(target) {
                    edges.insert(PublicEdge {
                        from: path.clone(),
                        to: ExportTarget::Note(target.clone()),
                    });
                } else {
                    leaks.push(Leak::InternalLink {
                        note: path.clone(),
                        line: outgoing.site.line,
                        written: outgoing.site.written.clone(),
                        target: target.clone(),
                    });
                }
            }

            let Some(mapping) = symbols.symbols_for_note(path) else {
                continue;
            };
            for link in mapping.links() {
                if allows_link(link, allowlist) {
                    published
                        .entry(link.human_key().to_owned())
                        .or_insert_with(|| link.signature().map(str::to_owned));
                    edges.insert(PublicEdge {
                        from: path.clone(),
                        to: ExportTarget::Symbol(link.human_key().to_owned()),
                    });
                } else {
                    leaks.push(Leak::PrivateSymbol {
                        note: path.clone(),
                        key: link.human_key().to_owned(),
                    });
                }
            }
            for claim in mapping.dangling() {
                if claim.target().contains("::") && !allows_claim(claim.target(), allowlist) {
                    leaks.push(Leak::PrivateSymbol {
                        note: path.clone(),
                        key: claim.target().to_owned(),
                    });
                }
            }
        }

        if !leaks.is_empty() {
            leaks.sort();
            leaks.dedup();
            return Err(ExportDefect::Leaked { leaks });
        }

        files.sort_by(|left, right| left.path.cmp(&right.path));
        let symbols = published
            .into_iter()
            .map(|(key, signature)| PublicSymbol { key, signature })
            .collect();
        Ok(Self {
            source_commit: source_commit.to_owned(),
            source_root: vault.root().to_path_buf(),
            files,
            symbols,
            edges: edges.into_iter().collect(),
        })
    }

    /// The commit the artifact was read at.
    #[must_use]
    pub fn source_commit(&self) -> &str {
        &self.source_commit
    }

    /// The exported notes, in path order.
    #[must_use]
    pub fn files(&self) -> &[ExportFile] {
        &self.files
    }

    /// The public symbols the exported notes claim, in key order.
    #[must_use]
    pub fn symbols(&self) -> &[PublicSymbol] {
        &self.symbols
    }

    /// The public edges, in `(from, to)` order.
    #[must_use]
    pub fn edges(&self) -> &[PublicEdge] {
        &self.edges
    }

    /// Whether the artifact publishes nothing.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// The manifest, derived from the files this artifact holds.
    #[must_use]
    pub fn manifest(&self) -> ExportManifest {
        ExportManifest {
            source_commit: self.source_commit.clone(),
            entries: self
                .files
                .iter()
                .map(|file| ManifestEntry {
                    path: file.path.clone(),
                    hash: file.hash.clone(),
                })
                .collect(),
        }
    }

    /// Write the artifact - one file per note, then [`MANIFEST`] - under `out`.
    ///
    /// `out` is the root of the published tree, not a vault: each note lands at
    /// `out/<vault-relative path>` and the manifest at `out/MANIFEST`. The
    /// directory is created as needed, so a fresh publish directory is one
    /// call, including an empty artifact whose only file is the manifest.
    ///
    /// # The vault is never a destination
    ///
    /// An `out` inside the source vault is refused with
    /// [`ExportDefect::InsideVault`] before anything is written. Publishing
    /// beside the notes would put a second copy of a note inside the vault and
    /// touch the source's mtime, which is the write this crate exists not to
    /// make. The comparison is against the canonical vault root: `out` is
    /// canonicalized when it exists and made absolute when it does not, so a
    /// symlinked publish directory that already exists is refused too, and a
    /// not-yet-created one is compared by spelling.
    ///
    /// # Errors
    ///
    /// Returns [`ExportDefect::InsideVault`] when `out` is the vault or under
    /// it, and [`ExportDefect::Write`] naming the first directory or file that
    /// could not be written.
    pub fn write(&self, out: &Path) -> Result<(), ExportDefect> {
        let out = self.publish_root(out)?;
        // The root is created before the loop, not only by a note's parent
        // directory: an empty selection writes no note, so without this the
        // manifest is the first write and it finds no directory to land in.
        // An empty export is the allowlist's strict default, not a failure.
        fs::create_dir_all(&out).map_err(|source| ExportDefect::Write {
            path: out.clone(),
            source,
        })?;
        for file in &self.files {
            let target = out.join(file.path.as_str());
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).map_err(|source| ExportDefect::Write {
                    path: parent.to_path_buf(),
                    source,
                })?;
            }
            fs::write(&target, &file.content).map_err(|source| ExportDefect::Write {
                path: target,
                source,
            })?;
        }
        let manifest = out.join(MANIFEST);
        fs::write(&manifest, self.manifest().render()).map_err(|source| ExportDefect::Write {
            path: manifest,
            source,
        })?;
        Ok(())
    }

    /// The absolute publish root, refusing one inside the vault.
    fn publish_root(&self, out: &Path) -> Result<PathBuf, ExportDefect> {
        let resolved = match fs::canonicalize(out) {
            Ok(resolved) => resolved,
            Err(_) => std::path::absolute(out).map_err(|source| ExportDefect::Write {
                path: out.to_path_buf(),
                source,
            })?,
        };
        if resolved.starts_with(&self.source_root) {
            return Err(ExportDefect::InsideVault { path: resolved });
        }
        Ok(resolved)
    }
}

/// Whether a note consents to publication, by both mechanisms.
///
/// The folder and the declaration have to agree. `layout` refuses to resolve a
/// disagreement for the report, and the export refuses to resolve one here:
/// the intersection is the only value neither mechanism objects to.
fn is_public(note: &IndexedNote) -> bool {
    note.folder_visibility() == Some(Visibility::Public)
        && note.visibility() == Some(Visibility::Public)
}

/// Everything a leak check needs to know about the notes that stay behind.
struct InternalMaterial {
    /// Frontmatter `id` values of the non-exported notes.
    ids: Vec<String>,
    /// Each non-exported note, and the spellings its path can appear as.
    paths: Vec<(String, NotePath)>,
}

impl InternalMaterial {
    /// Collect what the non-exported notes can be named by.
    fn of(index: &NoteIndex, public: &BTreeSet<NotePath>) -> Self {
        let mut ids: BTreeSet<String> = BTreeSet::new();
        let mut paths: BTreeSet<(String, NotePath)> = BTreeSet::new();
        for note in index.notes() {
            if public.contains(note.path()) {
                continue;
            }
            for (key, value) in note.frontmatter() {
                let value = value.trim();
                if key == "id" && !value.is_empty() {
                    ids.insert(value.to_owned());
                }
            }
            paths.insert((note.path().as_str().to_owned(), note.path().clone()));
            paths.insert((note.path().stem().to_owned(), note.path().clone()));
        }
        Self {
            ids: ids.into_iter().collect(),
            paths: paths.into_iter().collect(),
        }
    }
}

/// The symbol spellings a public note may not contain.
///
/// A symbol the allowlist permits is not in this list. A symbol it does not
/// permits contributes its qualified human key and its SCIP identity; a bare
/// identifier is left out because it is a word, not a key (see the module
/// documentation).
fn private_spellings(symbols: &SymbolMap, allowlist: &PublicAllowlist) -> Vec<String> {
    let mut spellings: BTreeSet<String> = BTreeSet::new();
    for symbol in symbols.symbols() {
        if allowlist.allows_symbol(symbol.human_key())
            || symbol
                .scip_id()
                .is_some_and(|id| allowlist.allows_symbol(id))
        {
            continue;
        }
        if symbol.human_key().contains("::") {
            spellings.insert(symbol.human_key().to_owned());
        }
        if let Some(id) = symbol.scip_id() {
            spellings.insert(id.to_owned());
        }
    }
    spellings.into_iter().collect()
}

/// Whether a resolved link names a symbol the allowlist permits.
fn allows_link(link: &SymbolLink, allowlist: &PublicAllowlist) -> bool {
    allowlist.allows_symbol(link.human_key())
        || link.scip_id().is_some_and(|id| allowlist.allows_symbol(id))
}

/// Whether an unresolved claim names a symbol the allowlist permits.
///
/// A claim may spell the key as `project::human_key`; the human half is what
/// the allowlist holds, so both spellings are tried.
fn allows_claim(target: &str, allowlist: &PublicAllowlist) -> bool {
    allowlist.allows_symbol(target)
        || target
            .split_once("::")
            .is_some_and(|(_, human)| allowlist.allows_symbol(human))
}

/// Refuse every category an exported note declares that is not allowed.
fn check_categories(note: &IndexedNote, allowlist: &PublicAllowlist, leaks: &mut Vec<Leak>) {
    let mut categories: BTreeSet<&str> = BTreeSet::new();
    if let Some(category) = note.category() {
        categories.insert(category);
    }
    for label in note.labels() {
        if let Some(category) = label.strip_prefix("category/") {
            categories.insert(category);
        }
    }
    for category in categories {
        if !allowlist.allows_category(category) {
            leaks.push(Leak::InternalCategory {
                note: note.path().clone(),
                category: category.to_owned(),
            });
        }
    }
}

/// Refuse every piece of internal material an exported file's text carries.
fn scan_content(
    leaks: &mut Vec<Leak>,
    path: &NotePath,
    content: &str,
    internal: &InternalMaterial,
    private: &[String],
) {
    for (position, line) in content.lines().enumerate() {
        let number = position + 1;
        if line.contains(INTERNAL_MARKER) {
            leaks.push(Leak::InternalMarker {
                note: path.clone(),
                line: number,
            });
        }
        if let Some(rule) = secret_on_line(line) {
            leaks.push(Leak::Secret {
                note: path.clone(),
                line: number,
                rule,
            });
        }
    }

    for id in &internal.ids {
        if content.contains(id.as_str()) {
            leaks.push(Leak::InternalNoteId {
                note: path.clone(),
                id: id.clone(),
            });
        }
    }
    for (spelling, target) in &internal.paths {
        if content.contains(spelling.as_str()) {
            leaks.push(Leak::InternalPath {
                note: path.clone(),
                path: target.clone(),
            });
        }
    }
    for key in private {
        if content.contains(key.as_str()) {
            leaks.push(Leak::PrivateSymbol {
                note: path.clone(),
                key: key.clone(),
            });
        }
    }
}

/// The secret shape `line` carries, when it carries one.
///
/// Six shapes, each a token a provider issues: a PEM private-key block, an AWS
/// access key, a GitHub token, a Slack token, an API key with the `sk-` prefix
/// and a bearer token in an `Authorization` header. The names are the words
/// [`Leak::Secret`] prints.
fn secret_on_line(line: &str) -> Option<&'static str> {
    if line.contains("-----BEGIN ") && line.contains(" PRIVATE KEY-----") {
        return Some("private-key-block");
    }
    if has_run(line, "AKIA", 16, |character| {
        character.is_ascii_uppercase() || character.is_ascii_digit()
    }) {
        return Some("aws-access-key");
    }
    if has_run(line, "ghp_", 36, |character| {
        character.is_ascii_alphanumeric()
    }) {
        return Some("github-token");
    }
    if has_run(line, "xoxb-", 10, |character| {
        character.is_ascii_alphanumeric() || character == '-'
    }) {
        return Some("slack-token");
    }
    if has_run(line, "sk-", 20, |character| {
        character.is_ascii_alphanumeric() || character == '_' || character == '-'
    }) {
        return Some("api-key");
    }
    if has_bearer(line) {
        return Some("bearer-token");
    }
    None
}

/// Whether `line` holds `prefix` followed by at least `minimum` token
/// characters.
///
/// The prefix has to start a token, not sit inside a word, so `risk-free` is
/// not an `sk-` key.
fn has_run(line: &str, prefix: &str, minimum: usize, allowed: impl Fn(char) -> bool) -> bool {
    let mut rest = line;
    while let Some(position) = rest.find(prefix) {
        let starts_a_token = rest[..position]
            .chars()
            .next_back()
            .is_none_or(|character| !character.is_alphanumeric());
        let token = &rest[position + prefix.len()..];
        if starts_a_token {
            let length = token
                .chars()
                .take_while(|character| allowed(*character))
                .count();
            let ends_a_token = token
                .chars()
                .nth(length)
                .is_none_or(|character| !character.is_alphanumeric());
            if length >= minimum && ends_a_token {
                return true;
            }
        }
        rest = token;
    }
    false
}

/// Whether `line` carries an `Authorization: Bearer` token.
fn has_bearer(line: &str) -> bool {
    let Some(position) = line.find("Bearer ") else {
        return false;
    };
    if !line[..position].contains("Authorization") {
        return false;
    }
    line[position + "Bearer ".len()..]
        .chars()
        .take_while(|character| {
            character.is_ascii_alphanumeric()
                || matches!(character, '.' | '_' | '~' | '+' | '/' | '=' | '-')
        })
        .count()
        >= 20
}

#[cfg(test)]
mod tests {
    use crate::replen_graph::{ProjectKey, Range, SymbolRef};
    use crate::replen_testkit::TempDir;

    use super::*;
    use crate::replen_vault::index::Vocabulary;
    use crate::replen_vault::note::Note;
    use crate::replen_vault::symbols::{CodeSymbol, SymbolNote};

    type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

    /// An internal note that every leak fixture can be caught against.
    const INTERNAL: &str = "---\ntitle: The secret note\nvisibility: internal\nid: secret-note-id\n---\n\n# The secret note\n\nInternal prose.\n";

    /// A workspace with a vault, the notes written, and the directory kept
    /// alive by the caller.
    fn workspace(label: &str, notes: &[(&str, &str)]) -> Fallible<(TempDir, Vault)> {
        let dir = TempDir::new(label)?;
        let vault = Vault::init(&dir.join("workspace"))?;
        for (path, source) in notes {
            write_note(&vault, &NotePath::parse(path)?, source)?;
        }
        Ok((dir, vault))
    }

    /// Write one fixture note through the crate's raw writer.
    ///
    /// `Note::write_raw` is a named write path (`tests/no_write_back.rs`), so a
    /// unit test that writes a fixture adds no second one.
    fn write_note(vault: &Vault, path: &NotePath, source: &str) -> Fallible<()> {
        let target = vault.path_of(path);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        Note::parse(path.clone(), source.to_owned())?.write_raw(&target)?;
        Ok(())
    }

    /// The index of `vault`, with the projects the fixtures claim.
    fn index_of(vault: &Vault) -> Fallible<NoteIndex> {
        Ok(NoteIndex::build_in(
            vault,
            &Vocabulary::new().with_projects(["replen-graph", "alpha"]),
        )?)
    }

    /// The symbol map the index implies.
    fn symbol_map(index: &NoteIndex, symbols: &[CodeSymbol]) -> SymbolMap {
        let notes: Vec<SymbolNote> = index.notes().iter().map(SymbolNote::from).collect();
        SymbolMap::build(&notes, symbols, &[])
    }

    /// Build an export from a fresh vault and hand back both.
    fn try_export(
        vault: &Vault,
        symbols: &[CodeSymbol],
        allowlist: &PublicAllowlist,
        commit: &str,
    ) -> Fallible<Result<PublicExport, ExportDefect>> {
        let index = index_of(vault)?;
        let map = symbol_map(&index, symbols);
        Ok(PublicExport::build(vault, &index, &map, allowlist, commit))
    }

    /// Export a fresh workspace and return the leaks it was refused with.
    fn leaks_of(
        label: &str,
        notes: &[(&str, &str)],
        symbols: &[CodeSymbol],
        allowlist: &PublicAllowlist,
    ) -> Fallible<Vec<Leak>> {
        let (_dir, vault) = workspace(label, notes)?;
        match try_export(&vault, symbols, allowlist, "abc123")? {
            Err(ExportDefect::Leaked { leaks }) => Ok(leaks),
            Err(other) => Err(format!("expected leaks, got {other}").into()),
            Ok(export) => Err(format!(
                "expected leaks, but the export published {} file(s)",
                export.files().len()
            )
            .into()),
        }
    }

    /// A catalog symbol.
    fn code_symbol(
        project: &str,
        key: &str,
        human: &str,
        file: &str,
        signature: Option<&str>,
    ) -> Fallible<CodeSymbol> {
        let project = ProjectKey::parse(project)?;
        let mut symbol = CodeSymbol::new(
            SymbolRef::new(&project, key)?,
            human,
            file,
            Range::point(4, 0),
        )?;
        if let Some(signature) = signature {
            symbol = symbol.signed(signature)?;
        }
        Ok(symbol)
    }

    /// A note that consents to publication, around `body`.
    fn public_note(frontmatter_extra: &str, body: &str) -> String {
        format!("---\ntitle: A public note\nvisibility: public\n{frontmatter_extra}---\n\n{body}")
    }

    #[test]
    fn export_materialises_a_public_only_subset() -> Fallible<()> {
        let notes = [
            (
                "public/guide/intro.md",
                "---\ntitle: Intro\nvisibility: public\ncategory: guide\n---\n\nSee [[outro]].\n",
            ),
            (
                "public/guide/outro.md",
                "---\ntitle: Outro\nvisibility: public\ncategory: guide\n---\n\nEnd.\n",
            ),
            ("internal/secret.md", INTERNAL),
            (
                "public/draft.md",
                "---\ntitle: Draft\nvisibility: internal\n---\n\nNot ready.\n",
            ),
            (
                "_meta/index.md",
                "---\ntitle: Index\nvisibility: meta\n---\n\n- [[intro]]\n",
            ),
        ];
        let (_dir, vault) = workspace("export-subset", &notes)?;
        let allowlist = PublicAllowlist::new().category("guide");
        let export = try_export(&vault, &[], &allowlist, "abc123")?
            .map_err(|error| format!("the public subset was refused: {error}"))?;

        let paths: Vec<&str> = export
            .files()
            .iter()
            .map(|file| file.path().as_str())
            .collect();
        assert_eq!(
            paths,
            vec!["public/guide/intro.md", "public/guide/outro.md"]
        );
        assert_eq!(export.files()[0].content(), notes[0].1);
        assert_eq!(
            export.files()[0].hash(),
            digest(notes[0].1),
            "the hash is the file's own bytes"
        );
        assert_eq!(export.source_commit(), "abc123");

        let edge = PublicEdge {
            from: NotePath::parse("public/guide/intro.md")?,
            to: ExportTarget::Note(NotePath::parse("public/guide/outro.md")?),
        };
        assert!(
            export.edges().contains(&edge),
            "the link between two exported notes is an edge: {:?}",
            export.edges()
        );
        assert!(
            export
                .files()
                .iter()
                .all(|file| file.path().as_str() != "internal/secret.md"),
            "an internal note must not be in the artifact"
        );
        Ok(())
    }

    #[test]
    fn export_a_public_folder_without_the_declaration_is_not_exported() -> Fallible<()> {
        let notes = [
            ("public/none.md", "# No frontmatter\n\nProse.\n"),
            (
                "public/disagree.md",
                "---\ntitle: Disagree\nvisibility: internal\n---\n\nProse.\n",
            ),
            // The other direction: a declaration outside a public folder. The
            // export requires both mechanisms to agree, so a `public`
            // declaration in `internal/` or at the vault root does not publish
            // the note the folder says stays here.
            (
                "internal/declared.md",
                "---\ntitle: Declared\nvisibility: public\n---\n\nProse.\n",
            ),
            (
                "rooted.md",
                "---\ntitle: Rooted\nvisibility: public\n---\n\nProse.\n",
            ),
        ];
        let (_dir, vault) = workspace("export-consent", &notes)?;
        let export = try_export(&vault, &[], &PublicAllowlist::new(), "abc123")?
            .map_err(|error| format!("an absence must not be a refusal: {error}"))?;
        let paths: Vec<&str> = export
            .files()
            .iter()
            .map(|file| file.path().as_str())
            .collect();
        assert!(
            export.is_empty(),
            "a note is exported only when the folder and the frontmatter agree: {paths:?}"
        );
        assert!(
            !paths.contains(&"internal/declared.md"),
            "`visibility: public` outside `public/` is not a publication"
        );
        assert!(
            !paths.contains(&"rooted.md"),
            "a vault-root note has no public folder, whatever it declares"
        );
        Ok(())
    }

    #[test]
    fn export_manifest_reproduces_the_artifact() -> Fallible<()> {
        let notes = [
            (
                "public/a.md",
                "---\ntitle: A\nvisibility: public\n---\n\nA body.\n",
            ),
            (
                "public/b.md",
                "---\ntitle: B\nvisibility: public\n---\n\nB body.\n",
            ),
        ];
        let (_dir, vault) = workspace("export-manifest", &notes)?;
        let first = try_export(&vault, &[], &PublicAllowlist::new(), "c0ffee")?
            .map_err(|error| format!("the fixture was refused: {error}"))?;

        assert_eq!(
            first.files()[0].content(),
            notes[0].1,
            "the artifact carries the note's bytes"
        );
        assert!(
            first.manifest().render().contains("source-commit: c0ffee"),
            "the manifest names the source commit"
        );
        assert!(
            first.manifest().render().contains(first.files()[0].hash()),
            "the manifest carries a hash per file"
        );

        let second = try_export(&vault, &[], &PublicAllowlist::new(), "c0ffee")?
            .map_err(|error| format!("the second build was refused: {error}"))?;
        assert_eq!(
            first.manifest().render(),
            second.manifest().render(),
            "two builds of one commit are the same manifest"
        );
        assert_eq!(first, second, "and the same artifact");

        write_note(
            &vault,
            &NotePath::parse("public/a.md")?,
            "---\ntitle: A\nvisibility: public\n---\n\nA changed body.\n",
        )?;
        let third = try_export(&vault, &[], &PublicAllowlist::new(), "c0ffee")?
            .map_err(|error| format!("the third build was refused: {error}"))?;
        let before = first.manifest();
        let after = third.manifest();
        assert_ne!(
            before.render(),
            after.render(),
            "an edit changes the manifest"
        );
        assert_eq!(after.entries().len(), 2, "and not the file set");
        assert_eq!(
            after.entries()[0].path().as_str(),
            "public/a.md",
            "entries are in path order"
        );
        assert_eq!(
            after.entries()[1].hash(),
            before.entries()[1].hash(),
            "the untouched file's hash is the same"
        );
        assert_ne!(
            after.entries()[0].hash(),
            before.entries()[0].hash(),
            "the edited file's hash moved"
        );
        Ok(())
    }

    #[test]
    fn export_writes_the_artifact_and_its_manifest() -> Fallible<()> {
        let notes = [
            (
                "public/a.md",
                "---\ntitle: A\nvisibility: public\n---\n\nA body.\n",
            ),
            (
                "public/guide/b.md",
                "---\ntitle: B\nvisibility: public\n---\n\nB body.\n",
            ),
        ];
        let (dir, vault) = workspace("export-write", &notes)?;
        let export = try_export(&vault, &[], &PublicAllowlist::new(), "c0ffee")?
            .map_err(|error| format!("the fixture was refused: {error}"))?;

        let published = dir.join("published");
        export.write(&published)?;

        for file in export.files() {
            assert_eq!(
                std::fs::read_to_string(published.join(file.path().as_str()))?,
                file.content(),
                "{}: the artifact carries the note's bytes",
                file.path()
            );
        }

        let manifest = std::fs::read_to_string(published.join(MANIFEST))?;
        assert_eq!(
            manifest,
            export.manifest().render(),
            "the written manifest is the rendered manifest"
        );
        assert!(
            manifest.contains("source-commit: c0ffee"),
            "the manifest names the source commit:\n{manifest}"
        );
        for file in export.files() {
            let line = format!("{}  {}", file.hash(), file.path());
            assert!(
                manifest.lines().any(|candidate| candidate == line),
                "the manifest carries one hash for {}:\n{manifest}",
                file.path()
            );
        }
        assert_eq!(
            manifest.lines().count(),
            export.files().len() + 2,
            "the manifest is the two header lines and one line per file:\n{manifest}"
        );

        export.write(&published)?;
        assert_eq!(
            std::fs::read_to_string(published.join(MANIFEST))?,
            manifest,
            "a second write produces the same manifest"
        );

        let source = vault.path_of(&NotePath::parse("public/a.md")?);
        let before = std::fs::read_to_string(&source)?;
        let before_mtime = std::fs::metadata(&source)?.modified()?;
        let before_manifest = vault.root().join(MANIFEST);
        assert!(
            !before_manifest.exists(),
            "the vault holds no manifest before the refused write"
        );
        match export.write(vault.root()) {
            Err(ExportDefect::InsideVault { .. }) => {}
            Err(other) => return Err(format!("unexpected refusal: {other}").into()),
            Ok(()) => return Err("writing into the vault must be refused".into()),
        }
        assert_eq!(
            std::fs::read_to_string(&source)?,
            before,
            "the refused write left the note alone"
        );
        assert!(
            !before_manifest.exists(),
            "the refusal happens before a byte: no manifest was written into the vault"
        );
        assert_eq!(
            std::fs::metadata(&source)?.modified()?,
            before_mtime,
            "the refused write did not even rewrite the note in place"
        );
        Ok(())
    }

    #[test]
    fn export_writes_an_empty_artifact_and_its_manifest() -> Fallible<()> {
        // An internal-only vault and an empty allowlist select nothing. That is
        // the strict default, not an error: the artifact is the manifest alone,
        // and the publish root has to exist for it to land in.
        let notes = [("internal/secret.md", INTERNAL)];
        let (dir, vault) = workspace("export-empty", &notes)?;
        let export = try_export(&vault, &[], &PublicAllowlist::new(), "c0ffee")?
            .map_err(|error| format!("an empty selection was refused: {error}"))?;
        assert!(export.is_empty(), "the fixture selected something");

        let published = dir.join("published");
        export.write(&published)?;

        let manifest = std::fs::read_to_string(published.join(MANIFEST))?;
        assert_eq!(
            manifest,
            export.manifest().render(),
            "the written manifest is the rendered manifest"
        );
        assert!(
            manifest.contains("files: 0"),
            "an empty export says so in the manifest:\n{manifest}"
        );
        assert!(
            manifest.contains("source-commit: c0ffee"),
            "the empty manifest still names the source commit:\n{manifest}"
        );
        Ok(())
    }

    #[test]
    fn export_publishes_allowlisted_symbols_and_their_edges() -> Fallible<()> {
        let source = public_note("claims:\n  - replen-graph::Graph::open\n", "Prose.\n");
        let notes = [("public/a.md", source.as_str())];
        let symbol = code_symbol(
            "replen-graph",
            "crates/replen-graph/src/graph.rs#Graph::open",
            "Graph::open",
            "crates/replen-graph/src/graph.rs",
            Some("fn open(path: &Path) -> Result<Graph>"),
        )?;
        let (_dir, vault) = workspace("export-symbols", &notes)?;

        let allowed = PublicAllowlist::new().symbol("Graph::open");
        let export = try_export(&vault, std::slice::from_ref(&symbol), &allowed, "abc123")?
            .map_err(|error| format!("an allowlisted symbol was refused: {error}"))?;
        assert_eq!(export.symbols().len(), 1);
        assert_eq!(export.symbols()[0].key(), "Graph::open");
        assert_eq!(
            export.symbols()[0].signature(),
            Some("fn open(path: &Path) -> Result<Graph>")
        );
        assert!(
            export.edges().contains(&PublicEdge {
                from: NotePath::parse("public/a.md")?,
                to: ExportTarget::Symbol(String::from("Graph::open")),
            }),
            "the claim is an edge to the symbol"
        );

        let refused = try_export(
            &vault,
            std::slice::from_ref(&symbol),
            &PublicAllowlist::new(),
            "abc123",
        )?;
        match refused {
            Err(ExportDefect::Leaked { leaks }) => {
                assert!(
                    leaks.iter().any(|leak| matches!(
                        leak,
                        Leak::PrivateSymbol { key, .. } if key == "Graph::open"
                    )),
                    "the refusal names the unconcealed symbol key: {leaks:?}"
                );
            }
            Err(other) => return Err(format!("unexpected refusal: {other}").into()),
            Ok(_) => return Err("a symbol off the allowlist must refuse the export".into()),
        }
        Ok(())
    }

    #[test]
    fn export_refuses_a_link_relinked_to_a_private_key() -> Fallible<()> {
        // The note claims `alpha::Thing::run`, and its text says exactly that.
        // A rebuild over the first map's anchors confirms the function by
        // signature and moves the link to `Other::run` - a key and a signature
        // the note never spells. `private_spellings` scans the note's text, so
        // it cannot see the relinked key; only the link gate can refuse it.
        let source = public_note("claims:\n  - alpha::Thing::run\n", "Prose.\n");
        let notes = [("public/a.md", source.as_str())];
        let (_dir, vault) = workspace("export-relink", &notes)?;
        let index = index_of(&vault)?;
        let symbol_notes: Vec<SymbolNote> = index.notes().iter().map(SymbolNote::from).collect();

        let before = code_symbol(
            "alpha",
            "a#Thing::run",
            "Thing::run",
            "crates/alpha/src/a.rs",
            Some("fn run(&self) -> u8"),
        )?;
        let first = SymbolMap::build(&symbol_notes, std::slice::from_ref(&before), &[]);

        let after = code_symbol(
            "alpha",
            "b#Other::run",
            "Other::run",
            "crates/alpha/src/b.rs",
            Some("fn run(&self) -> u8"),
        )?;
        let second = SymbolMap::build(&symbol_notes, std::slice::from_ref(&after), first.anchors());

        let path = NotePath::parse("public/a.md")?;
        let view = second
            .symbols_for_note(&path)
            .ok_or("the note is not in the relinked map")?;
        assert_eq!(
            view.links().len(),
            1,
            "the anchor must relink the claim to one symbol: {view:?}"
        );
        assert_eq!(
            view.links()[0].human_key(),
            "Other::run",
            "the claim now resolves to a key the note does not spell"
        );
        assert!(
            !source.contains("Other::run"),
            "the fixture only falsifies the gate if the text cannot be scanned"
        );

        match PublicExport::build(&vault, &index, &second, &PublicAllowlist::new(), "abc123") {
            Err(ExportDefect::Leaked { leaks }) => {
                let expected = Leak::PrivateSymbol {
                    note: path,
                    key: String::from("Other::run"),
                };
                assert_eq!(
                    leaks,
                    vec![expected],
                    "the refusal names the key the link now resolves to"
                );
                assert!(
                    leaks[0].to_string().contains("Other::run"),
                    "the refusal names the exact key: {}",
                    leaks[0]
                );
            }
            Err(other) => return Err(format!("unexpected refusal: {other}").into()),
            Ok(_) => {
                return Err("a link that resolves to a private key must refuse the export".into());
            }
        }
        Ok(())
    }

    #[test]
    fn export_without_a_source_commit_is_refused() -> Fallible<()> {
        let source = public_note("", "Prose.\n");
        let notes = [("public/a.md", source.as_str())];
        let (_dir, vault) = workspace("export-no-commit", &notes)?;
        match try_export(&vault, &[], &PublicAllowlist::new(), "  ")? {
            Err(ExportDefect::MissingCommit) => Ok(()),
            Err(other) => Err(format!("unexpected refusal: {other}").into()),
            Ok(_) => Err("an export with no source commit must be refused".into()),
        }
    }

    #[test]
    fn leak_fixtures_an_internal_note_id_fails_the_export() -> Fallible<()> {
        let source = public_note("", "The id is secret-note-id and it is quoted.\n");
        let notes = [
            ("internal/secret.md", INTERNAL),
            ("public/guide/a.md", source.as_str()),
        ];
        let leaks = leaks_of("leak-id", &notes, &[], &PublicAllowlist::new())?;
        let expected = Leak::InternalNoteId {
            note: NotePath::parse("public/guide/a.md")?,
            id: String::from("secret-note-id"),
        };
        assert_eq!(leaks, vec![expected]);
        assert!(
            leaks[0].to_string().contains("secret-note-id"),
            "the refusal names the exact id: {}",
            leaks[0]
        );
        Ok(())
    }

    #[test]
    fn leak_fixtures_an_internal_path_fails_the_export() -> Fallible<()> {
        let source = public_note("", "The rest lives in internal/secret.md.\n");
        let notes = [
            ("internal/secret.md", INTERNAL),
            ("public/guide/a.md", source.as_str()),
        ];
        let leaks = leaks_of("leak-path", &notes, &[], &PublicAllowlist::new())?;
        let expected = Leak::InternalPath {
            note: NotePath::parse("public/guide/a.md")?,
            path: NotePath::parse("internal/secret.md")?,
        };
        assert_eq!(leaks, vec![expected]);
        assert!(
            leaks[0].to_string().contains("internal/secret.md"),
            "the refusal names the exact path: {}",
            leaks[0]
        );
        Ok(())
    }

    #[test]
    fn leak_fixtures_a_private_symbol_key_fails_the_export() -> Fallible<()> {
        let source = public_note("", "It calls Graph::open here.\n");
        let notes = [
            ("internal/secret.md", INTERNAL),
            ("public/guide/a.md", source.as_str()),
        ];
        let symbol = code_symbol(
            "replen-graph",
            "crates/replen-graph/src/graph.rs#Graph::open",
            "Graph::open",
            "crates/replen-graph/src/graph.rs",
            None,
        )?;
        let leaks = leaks_of(
            "leak-symbol",
            &notes,
            std::slice::from_ref(&symbol),
            &PublicAllowlist::new(),
        )?;
        let expected = Leak::PrivateSymbol {
            note: NotePath::parse("public/guide/a.md")?,
            key: String::from("Graph::open"),
        };
        assert_eq!(leaks, vec![expected]);
        assert!(
            leaks[0].to_string().contains("Graph::open"),
            "the refusal names the exact key: {}",
            leaks[0]
        );
        Ok(())
    }

    #[test]
    fn export_refuses_a_dangling_claim_to_an_unlisted_symbol() -> Fallible<()> {
        // The claim names no catalog symbol, so it has no spelling to scan for
        // in the text. The qualified key is still a public-symbol decision, and
        // an empty allowlist refuses the whole export rather than dropping the
        // claim the note makes.
        let source = public_note("claims:\n  - alpha::Missing::run\n", "Prose.\n");
        let notes = [("public/a.md", source.as_str())];
        let (_dir, vault) = workspace("export-dangling", &notes)?;
        match try_export(&vault, &[], &PublicAllowlist::new(), "abc123")? {
            Err(ExportDefect::Leaked { leaks }) => {
                let expected = Leak::PrivateSymbol {
                    note: NotePath::parse("public/a.md")?,
                    key: String::from("alpha::Missing::run"),
                };
                assert_eq!(
                    leaks,
                    vec![expected],
                    "the refusal names the claim the note wrote"
                );
                assert!(
                    leaks[0].to_string().contains("alpha::Missing::run"),
                    "the refusal names the exact key: {}",
                    leaks[0]
                );
            }
            Err(other) => return Err(format!("unexpected refusal: {other}").into()),
            Ok(_) => {
                return Err("an unlisted qualified claim must refuse the export".into());
            }
        }
        Ok(())
    }

    #[test]
    fn leak_fixtures_an_internal_category_fails_the_export() -> Fallible<()> {
        let source = public_note("category: kernel\n", "Prose.\n");
        let notes = [
            ("internal/secret.md", INTERNAL),
            ("public/guide/a.md", source.as_str()),
        ];
        let leaks = leaks_of("leak-category", &notes, &[], &PublicAllowlist::new())?;
        let expected = Leak::InternalCategory {
            note: NotePath::parse("public/guide/a.md")?,
            category: String::from("kernel"),
        };
        assert_eq!(leaks, vec![expected]);
        assert!(
            leaks[0].to_string().contains("kernel"),
            "the refusal names the exact category: {}",
            leaks[0]
        );
        Ok(())
    }

    #[test]
    fn leak_fixtures_each_category_declaration_is_refused() -> Fallible<()> {
        // The frontmatter field and a body `#category/` tag are different
        // declarations of the same category, and both are read. Each fixture
        // declares its category through exactly one of them, so removing either
        // branch of `check_categories` leaves one fixture published.
        let cases = [
            ("frontmatter", "category: kernel\n", "Prose.\n"),
            ("body-tag", "", "Prose.\n\n#category/kernel\n"),
        ];
        for (label, frontmatter_extra, body) in cases {
            let source = public_note(frontmatter_extra, body);
            let notes = [("public/guide/a.md", source.as_str())];
            let leaks = leaks_of(
                &format!("leak-category-{label}"),
                &notes,
                &[],
                &PublicAllowlist::new(),
            )?;
            let expected = Leak::InternalCategory {
                note: NotePath::parse("public/guide/a.md")?,
                category: String::from("kernel"),
            };
            assert_eq!(
                leaks,
                vec![expected],
                "{label}: the {label} category must be refused, and only it"
            );
        }
        Ok(())
    }

    #[test]
    fn leak_fixtures_a_secret_pattern_fails_the_export() -> Fallible<()> {
        let source = public_note("", concat!("key AKIA", "IOSFODNN7EXAMPLE\n"));
        let notes = [
            ("internal/secret.md", INTERNAL),
            ("public/guide/a.md", source.as_str()),
        ];
        let leaks = leaks_of("leak-secret", &notes, &[], &PublicAllowlist::new())?;
        let expected = Leak::Secret {
            note: NotePath::parse("public/guide/a.md")?,
            line: 6,
            rule: "aws-access-key",
        };
        assert_eq!(leaks, vec![expected]);
        assert!(
            leaks[0].to_string().contains("aws-access-key"),
            "the refusal names the shape: {}",
            leaks[0]
        );
        Ok(())
    }

    #[test]
    fn leak_fixtures_the_internal_marker_fails_the_export() -> Fallible<()> {
        let source = public_note("", "<!-- ai:internal -->\n");
        let notes = [
            ("internal/secret.md", INTERNAL),
            ("public/guide/a.md", source.as_str()),
        ];
        let leaks = leaks_of("leak-marker", &notes, &[], &PublicAllowlist::new())?;
        let expected = Leak::InternalMarker {
            note: NotePath::parse("public/guide/a.md")?,
            line: 6,
        };
        assert_eq!(leaks, vec![expected]);
        assert!(
            leaks[0].to_string().contains(INTERNAL_MARKER),
            "the refusal names the marker: {}",
            leaks[0]
        );
        Ok(())
    }

    #[test]
    fn leak_fixtures_every_documented_secret_shape_fails_the_export() -> Fallible<()> {
        // One fixture per shape named in `secret_on_line`'s documentation, so
        // deleting any one branch leaves a shape the export publishes and this
        // test fails on.
        let shapes = [
            (
                concat!("-----BEGIN RSA ", "PRIVATE KEY-----"),
                "private-key-block",
            ),
            (concat!("key AKIA", "IOSFODNN7EXAMPLE"), "aws-access-key"),
            (
                concat!("token ghp_", "0123456789abcdefghijklmnopqrstuvwxyz"),
                "github-token",
            ),
            ("hook xoxb-1234567890", "slack-token"),
            (concat!("key sk-", "abcdefghij0123456789"), "api-key"),
            (
                concat!("Authorization: Bearer ", "abcdefghij0123456789"),
                "bearer-token",
            ),
        ];
        for (body, rule) in shapes {
            let source = public_note("", body);
            let notes = [
                ("internal/secret.md", INTERNAL),
                ("public/guide/a.md", source.as_str()),
            ];
            let leaks = leaks_of("leak-secret-shapes", &notes, &[], &PublicAllowlist::new())?;
            let expected = Leak::Secret {
                note: NotePath::parse("public/guide/a.md")?,
                line: 6,
                rule,
            };
            assert_eq!(
                leaks,
                vec![expected],
                "{rule}: the {rule} fixture must be caught, and only it"
            );
        }
        Ok(())
    }

    #[test]
    fn leak_fixtures_a_link_that_resolves_internally_fails_the_export() -> Fallible<()> {
        let source = public_note("", "See [[secret]].\n");
        let notes = [
            ("internal/secret.md", INTERNAL),
            ("public/guide/a.md", source.as_str()),
        ];
        let leaks = leaks_of("leak-link", &notes, &[], &PublicAllowlist::new())?;
        let expected = Leak::InternalLink {
            note: NotePath::parse("public/guide/a.md")?,
            line: 6,
            written: String::from("[[secret]]"),
            target: NotePath::parse("internal/secret.md")?,
        };
        assert_eq!(leaks, vec![expected]);
        assert!(
            leaks[0].to_string().contains("[[secret]]")
                && leaks[0].to_string().contains("internal/secret.md"),
            "the refusal names the exact link and its target: {}",
            leaks[0]
        );
        Ok(())
    }

    #[test]
    fn leak_fixtures_a_clean_public_note_is_exported() -> Fallible<()> {
        let source = public_note("category: guide\n", "Ordinary prose about nothing.\n");
        let notes = [
            ("internal/secret.md", INTERNAL),
            ("public/guide/a.md", source.as_str()),
        ];
        let (_dir, vault) = workspace("leak-control", &notes)?;
        let export = try_export(
            &vault,
            &[],
            &PublicAllowlist::new().category("guide"),
            "abc123",
        )?
        .map_err(|error| format!("the clean control was refused: {error}"))?;
        assert_eq!(export.files().len(), 1);
        Ok(())
    }
}
