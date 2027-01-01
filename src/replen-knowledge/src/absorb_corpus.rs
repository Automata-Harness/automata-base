//! The corpus: its declaration, its documents, and the provenance a section
//! carries.
//!
//! # What this is
//!
//! `corpus.json` under the marker declares the Markdown roots this tree indexes. This module
//! reads that declaration, walks the roots, and answers [`Corpus`]: the
//! documents it found, each with its kind, its content hash, and its sections -
//! the anchor, the heading, and the lines the section occupies.
//! [`CorpusDocument::provenance`] turns a section into the
//! [`DocumentProvenance`] a retrieval result carries, so the path, the anchor's
//! line and the hash travel with the answer instead of being guessed from a
//! path at query time.
//!
//! # Where it came from, and what changed
//!
//! This is X7.9a, the first slice of the knowledge absorption: `knowledge-mcp`'s
//! `src/corpus.rs`, `src/provenance.rs` and `src/parse/markdown.rs`,
//! reimplemented against this tree's shapes rather than pasted.
//! Each unit and the difference is recorded here; the three decisions that shape
//! this code are:
//!
//! - **The declaration is this tree's.** The reference declared each root with
//!   a `recursive` flag and a list of file extensions. `corpus.json` under the marker
//!   declares a root with an `id`, a `kind` and `include`/`exclude` globs, so
//!   the fields, the kind set and the matcher are the declaration's. The
//!   matcher is [`crate::replen_vault::symbols::glob_matches`], the one glob
//!   implementation this tree has.
//! - **The hash is the one this tree already records.** A note's content hash is
//!   [`crate::replen_graph::schema::digest`], which is what [`crate::replen_vault::IndexedNote::hash`]
//!   answers, and a corpus document that is also a note has to hash to the same
//!   value: a second content hash for the same bytes would make X7.9b's
//!   staleness check compare two values that can never agree. The reference used
//!   SHA-256; this crate's manifest is not this item's to change, and a hash that
//!   no other part of the tree records is worse than the tree's own.
//! - **The anchor is the vault's.** [`crate::replen_vault::parse::slug::slug`] is the one
//!   anchor rule in this tree: `[[Note#Heading]]` resolves through it, so a
//!   corpus section addressed `path#anchor` has to answer to the same slug or one
//!   document has two addresses. The reference's `slugify` differs exactly where
//!   punctuation sits between two letters (`recall(query,` is `recallquery`
//!   there and `recall-query` here), and the vault's rule is the one already
//!   written into notes. For the same reason the section list is the vault's
//!   heading list ([`crate::replen_vault::parse::Document::headings`]): what counts as a
//!   heading is decided in one place, not two.
//!
//! # A refusal, not a degradation
//!
//! The reference skipped a root or a file it could not read and reported the
//! skip in a `degraded` list. Here a corpus that cannot be read in full is
//! refused: an empty corpus, a duplicate document id, a file that is not UTF-8
//! and a declared path that does not exist are [`CorpusDefect`]s, and each names
//! the thing it refused. A partial corpus is the failure mode an index cannot
//! detect later - every query answers from what was indexed and nothing says a
//! document is missing - so the refusal happens where the fact is still known.
//!
//! # A pure function of bytes
//!
//! [`parse_document`] takes bytes and touches nothing else: no filesystem, no
//! network, no clock, no model. [`Corpus::read`] is the one function that reads
//! the tree, and it only reads.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Component, Path, PathBuf};

use crate::replen_core::WORKSPACE_MARKER;
use serde::{Deserialize, Serialize};

/// The declaration this tree's corpus reads.
///
/// A function rather than a constant because a `const` cannot concatenate
/// [`WORKSPACE_MARKER`] with the rest of the path.
#[must_use]
pub fn declaration_path() -> PathBuf {
    Path::new(WORKSPACE_MARKER).join("corpus.json")
}

/// The declaration schema version this parser reads.
///
/// A declaration that says any other number is refused rather than read: the
/// version is a promise about the shape of the fields, and parsing this shape
/// out of a declaration that announced a different one is how a field silently
/// changes meaning.
pub const DECLARATION_VERSION: u32 = 1;

/// The code a declaration or a document that does not parse carries.
const CODE_INVALID: &str = "schema.invalid";

/// The code a corpus path that is not there carries.
const CODE_NOT_FOUND: &str = "path.not_found";

/// The code a corpus path that is unusable carries.
const CODE_PATH: &str = "path.invalid";

/// The code a corpus path outside the workspace carries.
const CODE_OUTSIDE: &str = "path.outside_workspace";

/// The kind of a corpus document, from the root that declared it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DocKind {
    /// A decision record.
    Adr,
    /// A page of prose knowledge.
    Wiki,
    /// The coverage matrix.
    Coverage,
    /// Anything else a declaration names.
    Other,
}

impl DocKind {
    /// The stable machine-readable name, as the declaration spells it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Adr => "adr",
            Self::Wiki => "wiki",
            Self::Coverage => "coverage",
            Self::Other => "other",
        }
    }
}

/// One declared corpus root: a directory (walked) or a single Markdown file.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct CorpusRoot {
    /// The name this root answers to in a refusal.
    pub id: String,
    /// The repository-relative path, `/`-separated.
    pub path: String,
    /// The kind every document under this root receives.
    pub kind: DocKind,
    /// The globs a file under a directory root must match. A directory root must
    /// declare at least one: a root that filters nothing reads whatever is
    /// there, and one stray binary would refuse the whole corpus for its bytes.
    ///
    /// A file root declares none: [`Corpus::read`] refuses a file root that
    /// carries one, because `accepts` is reached only from the directory branch
    /// and a glob there would be present and inert.
    #[serde(default)]
    pub include: Vec<String>,
    /// The globs a file under a directory root must not match. A file root
    /// declares none, for the reason [`Self::include`] gives.
    #[serde(default)]
    pub exclude: Vec<String>,
    /// The prose a human reading the declaration gets. Nothing here indexes it,
    /// so it is carried rather than interpreted.
    #[serde(default)]
    pub description: String,
}

impl CorpusRoot {
    /// Whether a path inside this root is a document.
    ///
    /// The path is relative to the root, not to the workspace: the declaration
    /// writes `exclude: ["adr/**"]` for the root whose path is `docs`, and a
    /// pattern is always read against what the root sees.
    ///
    /// A root that declares no `include` accepts nothing, and
    /// [`Corpus::read`] refuses it before this is asked. "No filter" would mean
    /// every file under the directory is a document - a stray `logo.png` would
    /// be read, hashed, and refused as non-UTF-8, taking the whole corpus with
    /// it - so a directory root has to say which files it means.
    fn accepts(&self, relative: &str) -> bool {
        if !self
            .include
            .iter()
            .any(|pattern| crate::replen_vault::symbols::glob_matches(pattern, relative))
        {
            return false;
        }
        !self
            .exclude
            .iter()
            .any(|pattern| crate::replen_vault::symbols::glob_matches(pattern, relative))
    }

    /// Refuses a path that is not repository-relative.
    ///
    /// A declaration is written inside the workspace and names what is inside
    /// it. An absolute path, or one that climbs out with `..`, is refused before
    /// anything is read: a corpus that can point anywhere is a corpus whose
    /// documents are not the workspace's.
    fn check_relative(&self) -> Result<(), CorpusDefect> {
        if is_relative(&self.path) {
            Ok(())
        } else {
            Err(CorpusDefect::PathNotRelative {
                root: self.id.clone(),
                path: self.path.clone(),
            })
        }
    }
}

/// Whether `path` is a repository-relative, `/`-separated path.
///
/// The one rule for every path a declaration names: not empty, not a root, and
/// every component a name rather than a climb. A declared root is held to it by
/// [`CorpusRoot::check_relative`], and the derived index is held to it by
/// [`CorpusDeclaration::parse`], because a path a rebuild may delete is a path
/// whose `..` reaches as far as the declaration is read.
fn is_relative(path: &str) -> bool {
    let parsed = Path::new(path);
    !path.trim().is_empty()
        && !parsed.is_absolute()
        && parsed
            .components()
            .all(|component| matches!(component, Component::Normal(_) | Component::CurDir))
}

/// Whether `path` names a directory below the workspace root rather than the
/// root itself.
///
/// `.` is repository-relative and names the whole workspace, so the relative
/// rule alone accepts it. That is right for a declared root and wrong for a
/// path a rebuild deletes: a derived index of `.` is a rebuild that removes the
/// tree it was built from.
fn names_a_directory_below(path: &str) -> bool {
    Path::new(path)
        .components()
        .any(|component| matches!(component, Component::Normal(_)))
}

/// The corpus declaration: the roots, and where a derived index would live.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct CorpusDeclaration {
    /// The declaration's schema version, which must be [`DECLARATION_VERSION`].
    #[serde(default = "first_version")]
    pub version: u32,
    /// The directory a derived index is written to. Declared here so a rebuild
    /// knows what it may delete; nothing in this slice writes it.
    ///
    /// It is validated as a repository-relative path, because a rebuild deletes
    /// what it names: an absolute value or one that climbs with `..` would be a
    /// delete-anywhere primitive (X7.9b), and the declaration is where it can be
    /// refused while the fact is still cheap.
    #[serde(default)]
    pub derived_index: String,
    /// The declared roots, in declaration order.
    pub roots: Vec<CorpusRoot>,
}

const fn first_version() -> u32 {
    DECLARATION_VERSION
}

impl CorpusDeclaration {
    /// Parses a declaration from its bytes.
    ///
    /// # Errors
    ///
    /// Returns [`CorpusDefect::MalformedDeclaration`] when the text is not the
    /// declared shape (a missing `roots`, an unknown `kind`, a field of the
    /// wrong type), [`CorpusDefect::UnsupportedVersion`] when it declares a
    /// version this parser does not read, [`CorpusDefect::Empty`] when it
    /// declares no roots, [`CorpusDefect::PathNotRelative`] when a root names a
    /// path outside the workspace, and [`CorpusDefect::DerivedIndexNotRelative`]
    /// when the derived index does.
    pub fn parse(text: &str) -> Result<Self, CorpusDefect> {
        let declaration: Self =
            serde_json::from_str(text).map_err(|error| CorpusDefect::MalformedDeclaration {
                detail: error.to_string(),
            })?;
        if declaration.version != DECLARATION_VERSION {
            return Err(CorpusDefect::UnsupportedVersion {
                version: declaration.version,
                supported: DECLARATION_VERSION,
            });
        }
        if declaration.roots.is_empty() {
            return Err(CorpusDefect::Empty {
                detail: String::from("the declaration declares no roots"),
            });
        }
        for root in &declaration.roots {
            root.check_relative()?;
        }
        // The same rule for the path a rebuild deletes. Empty is absent: the
        // field is optional, and a declaration that names no derived index
        // names nothing to delete.
        if !declaration.derived_index.trim().is_empty()
            && (!is_relative(&declaration.derived_index)
                || !names_a_directory_below(&declaration.derived_index))
        {
            return Err(CorpusDefect::DerivedIndexNotRelative {
                path: declaration.derived_index,
            });
        }
        Ok(declaration)
    }

    /// Loads a declaration from disk.
    ///
    /// # Errors
    ///
    /// Returns [`CorpusDefect::MissingDeclaration`] naming the file when it
    /// cannot be read, and whatever [`CorpusDeclaration::parse`] returns for the
    /// bytes it holds.
    pub fn load(path: &Path) -> Result<Self, CorpusDefect> {
        let text =
            std::fs::read_to_string(path).map_err(|error| CorpusDefect::MissingDeclaration {
                path: path.display().to_string(),
                detail: error.to_string(),
            })?;
        Self::parse(&text)
    }
}

/// One heading-delimited section of a document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Section {
    /// The GitHub-style anchor of the heading, or `""` for the preamble.
    pub anchor: String,
    /// The heading text, without the `#` markers.
    pub heading: String,
    /// The heading level, 1-6, or 0 for the preamble.
    pub level: u8,
    /// The 1-based line of the heading, or 1 for the preamble.
    pub line: u32,
    /// The 1-based line of the section's last body line; equal to [`Self::line`]
    /// when the body is empty.
    pub end_line: u32,
    /// The body, heading excluded, with trailing blank lines dropped.
    pub text: String,
}

/// One corpus document: its identity, its bytes, and its sections.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CorpusDocument {
    /// The repository-relative, `/`-separated path. A document is addressed by
    /// this id, and two documents cannot share one.
    pub id: String,
    /// The kind its root declared.
    pub kind: DocKind,
    /// The content hash of the bytes, as this tree records one.
    pub content_hash: String,
    /// The size in bytes.
    pub bytes: usize,
    /// The sections, in document order.
    pub sections: Vec<Section>,
}

impl CorpusDocument {
    /// The section with an exact anchor, the preamble included.
    #[must_use]
    pub fn section(&self, anchor: &str) -> Option<&Section> {
        self.sections
            .iter()
            .find(|section| section.anchor == anchor)
    }

    /// The provenance a result about `section` carries.
    #[must_use]
    pub fn provenance(&self, section: &Section) -> DocumentProvenance {
        DocumentProvenance {
            path: self.id.clone(),
            anchor: section.anchor.clone(),
            line: section.line,
            content_hash: self.content_hash.clone(),
        }
    }

    /// The provenance of the section an anchor names, when the document has it.
    #[must_use]
    pub fn provenance_of(&self, anchor: &str) -> Option<DocumentProvenance> {
        self.section(anchor).map(|section| self.provenance(section))
    }
}

/// Where in the corpus one answer came from.
///
/// The name is not [`crate::replen_graph::Provenance`], which answers a different
/// question - which tier produced a claim - because two types with one name and
/// two meanings is how a caller passes the wrong one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentProvenance {
    /// The repository-relative path of the document.
    pub path: String,
    /// The section's anchor, `""` for the whole document.
    pub anchor: String,
    /// The 1-based line the section's heading is on.
    pub line: u32,
    /// The content hash of the document the section belongs to.
    pub content_hash: String,
}

impl DocumentProvenance {
    /// The stable id of the item: `<path>#<anchor>`, or the bare path for a
    /// preamble.
    #[must_use]
    pub fn id(&self) -> String {
        if self.anchor.is_empty() {
            self.path.clone()
        } else {
            format!("{}#{}", self.path, self.anchor)
        }
    }
}

/// Parses one document's bytes into sections and a content hash.
///
/// The bytes are the only input: this is a pure function, so a caller that has
/// already read a file and a caller holding a literal are the same caller.
///
/// # Errors
///
/// Returns [`CorpusDefect::NotUtf8`] naming the id and the first invalid byte
/// when the bytes are not UTF-8, and [`CorpusDefect::UnreadableDocument`] when
/// the text is not a document the vault's parser reads.
pub fn parse_document(
    id: &str,
    kind: DocKind,
    bytes: &[u8],
) -> Result<CorpusDocument, CorpusDefect> {
    let text = std::str::from_utf8(bytes).map_err(|error| CorpusDefect::NotUtf8 {
        id: id.to_string(),
        offset: error.valid_up_to(),
    })?;
    let document = crate::replen_vault::parse::Document::parse(text).map_err(|defect| {
        CorpusDefect::UnreadableDocument {
            id: id.to_string(),
            detail: defect.to_string(),
        }
    })?;
    let lines = crate::replen_vault::parse::line::split(text);
    let headings = document.headings();
    let mut sections: Vec<Section> = Vec::with_capacity(headings.len() + 1);

    if let Some(first) = headings.first() {
        let (body, end_line) = section_body(&lines, 0, first.line.saturating_sub(1), 1);
        if !body.trim().is_empty() {
            sections.push(Section {
                anchor: String::new(),
                heading: String::new(),
                level: 0,
                line: 1,
                end_line,
                text: body,
            });
        }
    } else {
        // A document with no heading is one section, so it stays addressable:
        // prose without a title is still a document a result can point at, and
        // a document with no section at all is one no provenance can name.
        let (body, end_line) = section_body(&lines, 0, lines.len(), 1);
        sections.push(Section {
            anchor: String::new(),
            heading: String::new(),
            level: 0,
            line: 1,
            end_line,
            text: body,
        });
    }
    for (position, heading) in headings.iter().enumerate() {
        let next = headings
            .get(position + 1)
            .map_or(lines.len() + 1, |next| next.line);
        let line = u32::try_from(heading.line).unwrap_or(u32::MAX);
        let (body, end_line) = section_body(&lines, heading.line, next.saturating_sub(1), line);
        sections.push(Section {
            anchor: heading.slug.clone(),
            heading: heading.text.clone(),
            level: heading.level,
            line,
            end_line,
            text: body,
        });
    }

    Ok(CorpusDocument {
        id: id.to_string(),
        kind,
        content_hash: crate::replen_graph::schema::digest(text),
        bytes: bytes.len(),
        sections,
    })
}

/// Joins `lines[start..end]` - zero-based, end exclusive - and answers the text
/// with the 1-based line of its last non-blank line.
///
/// A body runs to the line before the next heading of any level, so no line of
/// a document belongs to two sections and a parent heading never absorbs its
/// children. Trailing blank lines are dropped; `heading_line` is the answer for
/// an empty body.
/// Joins `lines[start..end]` - zero-based, end exclusive - and answers the text
/// with the 1-based line of its last non-blank line.
///
/// A body runs to the line before the next heading of any level, so no line of
/// a document belongs to two sections and a parent heading never absorbs its
/// children. Trailing blank lines are dropped; `heading_line` is the answer for
/// an empty body.
///
/// The lines are the vault's own [`crate::replen_vault::parse::line::split`] and not
/// `str::lines`: the splitter recognises a lone `\r` as a terminator, so a
/// document written with CR line endings has the same line numbers here as the
/// heading list the same parser produced. `str::lines` counts one line where the
/// vault counts seven, and every body after the first heading is then read from
/// the wrong offset or from none.
fn section_body(
    lines: &[crate::replen_vault::parse::line::Line],
    start: usize,
    end: usize,
    heading_line: u32,
) -> (String, u32) {
    let slice = lines.get(start..end).unwrap_or_default();
    slice
        .iter()
        .rposition(|line| !line.text().trim().is_empty())
        .map_or_else(
            || (String::new(), heading_line),
            |last| {
                let text = slice
                    .get(..=last)
                    .unwrap_or_default()
                    .iter()
                    .map(crate::replen_vault::parse::line::Line::text)
                    .collect::<Vec<&str>>()
                    .join("\n");
                let line = u32::try_from(start + last + 1).unwrap_or(u32::MAX);
                (text, line.max(heading_line))
            },
        )
}

/// A read corpus: the declaration in force and the documents it named.
#[derive(Clone, Debug)]
pub struct Corpus {
    root: PathBuf,
    declaration: CorpusDeclaration,
    documents: Vec<CorpusDocument>,
}

impl Corpus {
    /// Reads every document the declaration names under `root`.
    ///
    /// The documents are sorted by id, so two reads of one tree answer in one
    /// order and a diff of two corpora is a diff of their documents.
    ///
    /// # The corpus is the workspace, resolved
    ///
    /// A declared root is resolved before anything is read, and refused when its
    /// resolution is not under the resolved workspace. `std::fs::metadata`
    /// follows a symlink, so a root that is one (or whose parent is one) would
    /// otherwise be read, hashed and reported under a repository-relative id
    /// that names a file the workspace does not contain: the provenance lie this
    /// module exists to prevent, and the reason `check_relative` alone is not
    /// enough.
    ///
    /// Resolution is the guard rather than a `symlink_metadata` check on the
    /// root, because a link in the middle of a declared path (`docs/linked/deep`
    /// where `linked` is a link) is invisible to the latter and closed by the
    /// former. The cost is that the workspace root is resolved too, so a
    /// workspace reached through a link is still one workspace and not two. A
    /// link *inside* a walked directory is still skipped, not followed: that is
    /// `walk`'s half of the rule, and it does not change.
    ///
    /// # Errors
    ///
    /// Returns [`CorpusDefect::MissingWorkspace`] when `root` itself cannot be
    /// resolved, [`CorpusDefect::MissingRoot`] when a declared path is not
    /// there, [`CorpusDefect::RootOutsideWorkspace`] when it resolves outside
    /// the workspace, [`CorpusDefect::UnreadableRoot`] when it is there and
    /// cannot be walked, [`CorpusDefect::NotUtf8Path`] when a file's name is not
    /// UTF-8, [`CorpusDefect::DuplicateDocument`] when two roots claim one id,
    /// [`CorpusDefect::FileRootFiltered`] when a file root declares a glob it
    /// would never apply, [`CorpusDefect::Empty`] when the roots match nothing,
    /// and whatever [`parse_document`] returns for a file's bytes.
    pub fn read(root: &Path, declaration: &CorpusDeclaration) -> Result<Self, CorpusDefect> {
        let mut documents: Vec<CorpusDocument> = Vec::new();
        let mut claimed: BTreeMap<String, String> = BTreeMap::new();
        let workspace = resolve_workspace(root)?;

        for declared in &declaration.roots {
            let absolute = root.join(&declared.path);
            let resolved =
                std::fs::canonicalize(&absolute).map_err(|error| CorpusDefect::MissingRoot {
                    root: declared.id.clone(),
                    path: declared.path.clone(),
                    detail: error.to_string(),
                })?;
            if !resolved.starts_with(&workspace) {
                return Err(CorpusDefect::RootOutsideWorkspace {
                    root: declared.id.clone(),
                    path: declared.path.clone(),
                    resolved: resolved.display().to_string(),
                    workspace: workspace.display().to_string(),
                });
            }
            let metadata =
                std::fs::metadata(&resolved).map_err(|error| CorpusDefect::UnreadableRoot {
                    root: declared.id.clone(),
                    path: declared.path.clone(),
                    detail: error.to_string(),
                })?;

            if metadata.is_dir() {
                if declared.include.is_empty() {
                    return Err(CorpusDefect::NoInclude {
                        root: declared.id.clone(),
                        path: declared.path.clone(),
                    });
                }
                let mut files: Vec<PathBuf> = Vec::new();
                walk(&resolved, &mut files).map_err(|error| CorpusDefect::UnreadableRoot {
                    root: declared.id.clone(),
                    path: declared.path.clone(),
                    detail: error.to_string(),
                })?;
                files.sort();
                for file in files {
                    let Some(relative) = relative_path(&resolved, &file) else {
                        return Err(CorpusDefect::NotUtf8Path {
                            path: file.display().to_string(),
                        });
                    };
                    if !declared.accepts(&relative) {
                        continue;
                    }
                    let id = join(&declared.path, &relative);
                    push(
                        &mut documents,
                        &mut claimed,
                        declared,
                        &id,
                        &read_bytes(&id, &file)?,
                    )?;
                }
            } else if metadata.is_file() {
                // A file root is one document, and `accepts` is reached only from
                // the directory branch. A glob here would be present and inert,
                // so the declaration is refused rather than read as if it meant
                // something.
                if !(declared.include.is_empty() && declared.exclude.is_empty()) {
                    return Err(CorpusDefect::FileRootFiltered {
                        root: declared.id.clone(),
                        path: declared.path.clone(),
                        fields: filter_fields(declared),
                    });
                }
                let id = declared.path.clone();
                push(
                    &mut documents,
                    &mut claimed,
                    declared,
                    &id,
                    &read_bytes(&id, &resolved)?,
                )?;
            } else {
                return Err(CorpusDefect::UnreadableRoot {
                    root: declared.id.clone(),
                    path: declared.path.clone(),
                    detail: String::from("it is neither a file nor a directory"),
                });
            }
        }

        if documents.is_empty() {
            let roots: Vec<&str> = declaration
                .roots
                .iter()
                .map(|root| root.id.as_str())
                .collect();
            return Err(CorpusDefect::Empty {
                detail: format!("the roots {} matched no documents", roots.join(", ")),
            });
        }
        documents.sort_by(|left, right| left.id.cmp(&right.id));
        Ok(Self {
            root: root.to_path_buf(),
            declaration: declaration.clone(),
            documents,
        })
    }

    /// The workspace root the corpus was read from.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The declaration in force.
    #[must_use]
    pub const fn declaration(&self) -> &CorpusDeclaration {
        &self.declaration
    }

    /// The documents, sorted by id.
    #[must_use]
    pub fn documents(&self) -> &[CorpusDocument] {
        &self.documents
    }

    /// The document with an exact id.
    #[must_use]
    pub fn document(&self, id: &str) -> Option<&CorpusDocument> {
        self.documents.iter().find(|document| document.id == id)
    }
}

/// The workspace root as the filesystem resolves it.
///
/// Both sides of the containment check are resolved, because a comparison
/// between a resolved path and a lexical one answers "outside" for a workspace
/// that is itself reached through a link. A root that cannot be resolved is the
/// workspace not being there, which is a different refusal from a declared path
/// that is not there, and it is named as such.
fn resolve_workspace(root: &Path) -> Result<PathBuf, CorpusDefect> {
    std::fs::canonicalize(root).map_err(|error| CorpusDefect::MissingWorkspace {
        path: root.display().to_string(),
        detail: error.to_string(),
    })
}

/// The glob fields a root declared, as a refusal spells them.
fn filter_fields(declared: &CorpusRoot) -> String {
    if declared.include.is_empty() {
        String::from("`exclude`")
    } else if declared.exclude.is_empty() {
        String::from("`include`")
    } else {
        String::from("`include` and `exclude`")
    }
}

/// Reads one file's bytes, naming the document when it cannot.
fn read_bytes(id: &str, path: &Path) -> Result<Vec<u8>, CorpusDefect> {
    std::fs::read(path).map_err(|error| CorpusDefect::UnreadableDocument {
        id: id.to_string(),
        detail: error.to_string(),
    })
}

/// Parses one document and appends it, refusing a second claim on its id.
fn push(
    documents: &mut Vec<CorpusDocument>,
    claimed: &mut BTreeMap<String, String>,
    declared: &CorpusRoot,
    id: &str,
    bytes: &[u8],
) -> Result<(), CorpusDefect> {
    if let Some(first) = claimed.get(id) {
        return Err(CorpusDefect::DuplicateDocument {
            id: id.to_string(),
            first: first.clone(),
            second: declared.id.clone(),
        });
    }
    documents.push(parse_document(id, declared.kind, bytes)?);
    claimed.insert(id.to_string(), declared.id.clone());
    Ok(())
}

/// Recursively collects the regular files under `directory`, sorted by the
/// caller.
///
/// A symlink is skipped rather than followed: the corpus is the workspace, and a
/// link is a path to somewhere else. A directory that cannot be read is an
/// error, not a shorter list - the caller names it.
///
/// This is the entry's half of that rule; the root's half is [`Corpus::read`],
/// which resolves a declared root and refuses one that resolves outside the
/// workspace, because `metadata` on a root follows a link where `file_type` on
/// an entry does not.
fn walk(directory: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(directory)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let path = entry.path();
        if file_type.is_dir() {
            walk(&path, out)?;
        } else if file_type.is_file() {
            out.push(path);
        }
    }
    Ok(())
}

/// The `/`-separated path of `file` inside `root`, when every component is
/// UTF-8.
fn relative_path(root: &Path, file: &Path) -> Option<String> {
    let relative = file.strip_prefix(root).ok()?;
    let mut parts: Vec<&str> = Vec::new();
    for component in relative.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_str()?),
            Component::CurDir => {}
            _ => return None,
        }
    }
    Some(parts.join("/"))
}

/// A repository-relative id: the root's declared path and what is under it.
fn join(root: &str, relative: &str) -> String {
    format!("{}/{relative}", root.trim_end_matches('/'))
}

/// Why a corpus could not be read.
///
/// Every variant names the thing it refused - the path, the id, the root - so a
/// reader is sent to the file that has to change, and never to "invalid input".
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CorpusDefect {
    /// The declaration, or the roots it names, yielded no document.
    Empty {
        /// Which corpus was empty and why.
        detail: String,
    },
    /// Two roots claim one document id.
    DuplicateDocument {
        /// The id both roots claim.
        id: String,
        /// The root that claimed it first.
        first: String,
        /// The root that claimed it second.
        second: String,
    },
    /// A declared path is not there.
    MissingRoot {
        /// The root's declared id.
        root: String,
        /// The path it declared.
        path: String,
        /// The operating system's reason.
        detail: String,
    },
    /// The declaration file itself is not there, or cannot be read.
    MissingDeclaration {
        /// The path the caller looked in.
        path: String,
        /// The operating system's reason.
        detail: String,
    },
    /// The workspace root the corpus was read from cannot be resolved.
    MissingWorkspace {
        /// The workspace root the caller passed.
        path: String,
        /// The operating system's reason.
        detail: String,
    },
    /// A declared path is there and cannot be read.
    UnreadableRoot {
        /// The root's declared id.
        root: String,
        /// The path it declared.
        path: String,
        /// The operating system's reason.
        detail: String,
    },
    /// A declared path is not repository-relative.
    PathNotRelative {
        /// The root's declared id.
        root: String,
        /// The path it declared.
        path: String,
    },
    /// The declaration's `derived_index` is not repository-relative, or names
    /// the workspace root rather than a directory below it.
    DerivedIndexNotRelative {
        /// The path it declared.
        path: String,
    },
    /// A declared path resolves outside the workspace.
    RootOutsideWorkspace {
        /// The root's declared id.
        root: String,
        /// The path it declared.
        path: String,
        /// What the filesystem resolved it to.
        resolved: String,
        /// The workspace root it was resolved against.
        workspace: String,
    },
    /// A directory root declares no `include` glob.
    NoInclude {
        /// The root's declared id.
        root: String,
        /// The path it declared.
        path: String,
    },
    /// A file root declares globs, which it never applies.
    FileRootFiltered {
        /// The root's declared id.
        root: String,
        /// The path it declared.
        path: String,
        /// The fields it declared: `include`, `exclude`, or both.
        fields: String,
    },
    /// A document's bytes are not UTF-8.
    NotUtf8 {
        /// The document's id.
        id: String,
        /// The byte offset of the first invalid byte.
        offset: usize,
    },
    /// A file's path is not UTF-8.
    NotUtf8Path {
        /// The path, as the operating system spells it.
        path: String,
    },
    /// The declaration is not the declared shape.
    MalformedDeclaration {
        /// What the parser objected to.
        detail: String,
    },
    /// The declaration declares a schema version this parser does not read.
    UnsupportedVersion {
        /// The version the declaration declares.
        version: u32,
        /// The version this parser reads.
        supported: u32,
    },
    /// A document's bytes are not a document the parser reads.
    UnreadableDocument {
        /// The document's id.
        id: String,
        /// What the parser objected to.
        detail: String,
    },
}

impl CorpusDefect {
    /// The code this refusal carries, from the closed set in `docs/errors.md`.
    ///
    /// The codes are borrowed, not invented: a code that exists only in a
    /// `match` arm is the defect that document exists to prevent.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Empty { .. }
            | Self::DuplicateDocument { .. }
            | Self::MalformedDeclaration { .. }
            | Self::UnsupportedVersion { .. }
            | Self::FileRootFiltered { .. }
            | Self::UnreadableDocument { .. }
            | Self::NotUtf8 { .. } => CODE_INVALID,
            Self::MissingRoot { .. }
            | Self::MissingDeclaration { .. }
            | Self::MissingWorkspace { .. } => CODE_NOT_FOUND,
            Self::UnreadableRoot { .. } | Self::NotUtf8Path { .. } | Self::NoInclude { .. } => {
                CODE_PATH
            }
            Self::PathNotRelative { .. }
            | Self::DerivedIndexNotRelative { .. }
            | Self::RootOutsideWorkspace { .. } => CODE_OUTSIDE,
        }
    }
}

impl fmt::Display for CorpusDefect {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty { detail } => {
                write!(formatter, "a corpus with no documents is empty: {detail}")
            }
            Self::DuplicateDocument { id, first, second } => write!(
                formatter,
                "two roots claim the document `{id}`: `{first}` and `{second}`"
            ),
            Self::MissingRoot { root, path, detail } => write!(
                formatter,
                "corpus root `{root}` names `{path}`, which does not exist ({detail})"
            ),
            Self::MissingDeclaration { path, detail } => write!(
                formatter,
                "the corpus declaration `{path}` could not be read ({detail})"
            ),
            Self::MissingWorkspace { path, detail } => write!(
                formatter,
                "the workspace root `{path}` could not be resolved ({detail})"
            ),
            Self::UnreadableRoot { root, path, detail } => write!(
                formatter,
                "corpus root `{root}` names `{path}`, which could not be read ({detail})"
            ),
            Self::PathNotRelative { root, path } => write!(
                formatter,
                "corpus root `{root}` names `{path}`, which is not a repository-relative path \
                 inside the workspace"
            ),
            Self::DerivedIndexNotRelative { path } => write!(
                formatter,
                "the corpus declaration's `derived_index` names `{path}`, which is not a \
                 repository-relative path to a directory below the workspace root"
            ),
            Self::RootOutsideWorkspace {
                root,
                path,
                resolved,
                workspace,
            } => write!(
                formatter,
                "corpus root `{root}` names `{path}`, which resolves to `{resolved}`, outside \
                 the workspace at `{workspace}`"
            ),
            Self::NoInclude { root, path } => write!(
                formatter,
                "corpus root `{root}` names the directory `{path}` and declares no `include` \
                 glob, so it names no document"
            ),
            Self::FileRootFiltered { root, path, fields } => write!(
                formatter,
                "corpus root `{root}` names the file `{path}` and declares {fields} globs, which \
                 a file root never applies: a file root is one document, so the globs are inert \
                 and would say it selects something it does not"
            ),
            Self::NotUtf8 { id, offset } => write!(
                formatter,
                "corpus file `{id}` is not UTF-8: the first invalid byte is at offset {offset}"
            ),
            Self::NotUtf8Path { path } => {
                write!(formatter, "corpus file `{path}` is not a UTF-8 path")
            }
            Self::MalformedDeclaration { detail } => write!(
                formatter,
                "the corpus declaration is not a declaration: {detail}"
            ),
            Self::UnsupportedVersion { version, supported } => write!(
                formatter,
                "the corpus declaration declares version {version}, which this parser does not \
                 read: it reads version {supported}"
            ),
            Self::UnreadableDocument { id, detail } => {
                write!(
                    formatter,
                    "corpus file `{id}` could not be parsed: {detail}"
                )
            }
        }
    }
}

impl std::error::Error for CorpusDefect {}
