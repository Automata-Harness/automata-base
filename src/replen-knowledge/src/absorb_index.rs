//! The corpus index: what a rebuild produces, and the revision it was built at.
//!
//! # What this is
//!
//! [`CorpusIndex::build`] turns a [`Corpus`] - the documents
//! [`crate::replen_knowledge::absorb_corpus`] parsed - into the store a rebuild writes: one entry
//! per **document**, keyed by its content hash, carrying every id that names it,
//! its byte count and its sections. [`CorpusIndex::store`] writes that store
//! under the declaration's `derived_index`, [`CorpusIndex::load`] reads it back
//! and refuses one built at another revision, and [`CorpusIndex::discard`]
//! removes it - which is the whole recovery procedure, because the store is
//! derived and nothing durable lives only in it. The directory all three name is
//! resolved before it is used and refused when it is not below the workspace, and
//! the store's file is refused when it is a link, so neither a declaration nor a
//! planted link can aim the recovery or the write at a file outside it. A
//! directory component that is a link and does not resolve is refused as well:
//! it is not a missing directory, and nothing below it can be written or
//! cleared.
//!
//! [`CorpusIndex::staleness`] is the question the store exists to answer: which
//! of its documents does the corpus on disk no longer hold? It answers once per
//! **content hash**, never once per id.
//!
//! # Three decisions
//!
//! **The identity of a document is its content hash, not its id.** A corpus can
//! reach one file through two roots - a root that is a link to another root's
//! directory yields `records/0001.md` and `docs/alias/0001.md` for the same
//! bytes - and [`Corpus::read`] cannot refuse that, because the two ids are
//! distinct and containment holds for both. So the corpus holds two documents
//! and the index holds one, with two names. Keying by id instead would report
//! that file stale twice and rebuild it twice; keying by hash makes the second
//! name a fact about the same bytes rather than a second document. The cost is
//! stated rather than hidden: two files whose bytes hash to one
//! [`crate::replen_graph::schema::digest`] would be one document here, which is a
//! collision in a 64-bit hash over a corpus of thousands, not a case the corpus
//! can produce on purpose.
//!
//! **The store is derived, and a torn write is refused rather than served.** The
//! file is the render of a [`CorpusIndex`] and nothing else: no clock, no host
//! path, no address. A write that a crash truncated is not a smaller index, it
//! is a [`IndexDefect::MalformedStore`], and the operator's answer is
//! [`CorpusIndex::discard`] and a rebuild. That is why the store is written
//! without a temporary-and-rename dance: a store that cannot be read is refused
//! by name, and no reader can mistake it for a current one.
//!
//! **A store built at another revision is refused, not replaced.** The store
//! records the revision its build read, and [`CorpusIndex::load`] and
//! [`CorpusIndex::store`] both run `check_revision`, which names the revision
//! the store holds and the one the caller is at. The shape is `replen-graph`'s
//! `freshness` rule, which records the commit it walked in `meta` and answers
//! `GraphError::StaleGraph { indexed, head }` when a caller names another one:
//! the answer is not cut, it is about a different tree. A store that recorded no
//! revision is **unknown** freshness rather than fresh, exactly as an unstamped
//! graph is, so the guard compares only when both sides name one; it refuses the
//! disagreement it can prove.
//!
//! # What the reference's units do, and what is here
//!
//! `knowledge-mcp` is the repository this slice absorbs, and the four units it
//! reads are:
//!
//! - `src/index.rs` is the store and the pass. `Index` opens a SQLite file,
//!   creates its schema, and answers documents, sections, relations, coverage
//!   rows, counts and a canonical content hash; `Indexer::reindex` walks the
//!   corpus, compares each file's content hash against the stored one, skips the
//!   unchanged files, upserts the rest with their sections and graph edges,
//!   drops the documents that vanished, rebuilds the `same-corpus` relation,
//!   and stamps `indexed_commit`, `built_at_unix_ms` and the schema and parser
//!   versions into `meta`. What is taken here is the shape of the pass: one
//!   entry per document keyed by the content hash, sections with their lines,
//!   the revision recorded beside the content, and a canonical rendering of the
//!   whole store. What is not taken is the database, the FTS tables, the
//!   embeddings, the synonym table, the relation pass and the wall-clock stamp -
//!   each is a later slice's behaviour or a fact this tree refuses to put in an
//!   answer. `git_revision` is not taken either: it spawns `git`, and a build
//!   here is a pure function of a corpus and a revision its caller already read.
//! - `tests/rebuild.rs` is the disposability proof: it mutates the corpus,
//!   records the incremental pass's index hash and query payloads, deletes the
//!   index file and its WAL companions, rebuilds, and asserts the same hash and
//!   the same payloads; a second pass over an unchanged corpus changes nothing,
//!   and the build stamp does not move on a no-op pass. What is taken here is
//!   the claim and its shape: delete-and-rebuild answers the same bytes, proved
//!   by a test rather than asserted. What is not taken is the incremental path -
//!   this slice has one build, and a rebuild is that build over a fresh read.
//! - `tests/staleness.rs` is the hash-keyed staleness proof: a changed file's
//!   hits are stale and no other file's are, `index_status` names exactly the
//!   changed document, a targeted reindex clears it, and a provenance hash
//!   follows the bytes rather than the file's timestamp. What is taken here is
//!   the rule - staleness is the content hash compared against the file on disk,
//!   so a `touch` cannot make a document stale and an edit cannot leave it
//!   fresh - and [`CorpusIndex::staleness`] is that rule over the parsed corpus.
//!   What is not taken is the per-hit `stale` flag, which is a retrieval answer
//!   (X7.9c), and the targeted reindex, which needs the incremental path.
//! - `tests/build_revision_guard.rs` is the reason the revision is worth
//!   recording at all: `build.rs` embeds the checkout's `HEAD` at compile time,
//!   Cargo decides whether to re-run it from the mtimes of `rerun-if-changed`
//!   paths, and on a branch checkout `HEAD` is a symbolic ref that a commit does
//!   not touch - so a binary built at one commit kept reporting another, and a
//!   `stale` classification was wrong in both directions. The test copies the
//!   shipped `build.rs` into a throwaway crate and builds it. What is taken here
//!   is the lesson, not the mechanism: a recorded revision goes stale silently
//!   unless the reader compares it, so the comparison is in the read path and
//!   names both revisions. What is not taken is the build-script wiring: this
//!   crate's revision is an argument, and no compiler invocation decides it.
//!
//! # A pure function of bytes
//!
//! [`CorpusIndex::build`] and [`CorpusIndex::render`] touch nothing: no clock,
//! no filesystem, no network, no model. [`CorpusIndex::store`] and
//! [`CorpusIndex::load`] are the two functions that touch a file, and they only
//! write the rendering and read it back. Two builds of one corpus therefore
//! render the same bytes, and the rendering carries nothing a host could change.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Component, Path, PathBuf};

use crate::replen_knowledge::absorb_corpus::{Corpus, CorpusDeclaration, DocKind};

/// The file a store is written to, inside the declaration's `derived_index`.
pub const INDEX_FILE: &str = "corpus.index";

/// The store schema this build writes and reads.
///
/// A store that announces another number is refused rather than parsed: the
/// store is derived, so the answer to a schema this build does not know is
/// delete and rebuild, and a refusal that names the version is what says so.
pub const INDEX_SCHEMA: u32 = 1;

/// The first field of the header record.
const HEADER: &str = "corpus-index";

/// The field separator inside a record.
///
/// A unit separator cannot occur in a path, a heading or an anchor that a
/// person typed, and [`escape`] closes the remaining door: a value that does
/// carry one is escaped, so it cannot forge a field or a record boundary.
const FIELD: char = '\u{1f}';

/// One name for a document: the id a root declared and the kind it declared.
///
/// Two names on one document are two ways of reaching the same bytes, and they
/// may disagree about the kind: the file is one document, and what each root
/// said it was is kept rather than collapsed to the first one read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentName {
    /// The repository-relative, `/`-separated id.
    pub id: String,
    /// The kind the root that declared this id gave it.
    pub kind: DocKind,
}

/// One section of an indexed document, as the index records it.
///
/// The body is not carried: the store is a map from an answer to the place it
/// came from - the path, the anchor, the line - and the bytes it is about are
/// the source's, which the content hash names. A copy of the text in the index
/// would be a second copy that a rebuild has to keep in agreement for no gain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexedSection {
    /// The GitHub-style anchor of the heading, or `""` for the preamble.
    pub anchor: String,
    /// The heading text, without the `#` markers.
    pub heading: String,
    /// The heading level, 1-6, or 0 for the preamble.
    pub level: u8,
    /// The 1-based line of the heading.
    pub line: u32,
    /// The 1-based line of the section's last body line.
    pub end_line: u32,
}

/// One indexed document, keyed by the hash of its bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexedDocument {
    /// The content hash of the bytes, as this tree records one.
    pub content_hash: String,
    /// The size in bytes.
    pub bytes: usize,
    /// Every id that names these bytes, sorted by id.
    pub names: Vec<DocumentName>,
    /// The sections, in document order.
    pub sections: Vec<IndexedSection>,
}

impl IndexedDocument {
    /// Every id that names this document, sorted.
    #[must_use]
    pub fn ids(&self) -> Vec<&str> {
        self.names.iter().map(|name| name.id.as_str()).collect()
    }
}

/// A document the store and the corpus disagree about.
///
/// Named by its content hash and by the ids the **store** holds for it, because
/// the entry is the one that has to be rebuilt or dropped; an [`Staleness::added`]
/// entry is the same shape, and names the ids the corpus holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentChange {
    /// The content hash the entry is about.
    pub content_hash: String,
    /// Every id that named it on the side the entry came from, sorted.
    pub ids: Vec<String>,
}

/// What a store and a corpus disagree about.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Staleness {
    /// Documents the store holds that the corpus no longer holds, one entry per
    /// content hash.
    pub stale: Vec<DocumentChange>,
    /// Documents the corpus holds that the store does not, one entry per
    /// content hash.
    pub added: Vec<DocumentChange>,
    /// How many content hashes both sides hold with the same names - the same
    /// ids, each with the same kind.
    pub unchanged: usize,
}

impl Staleness {
    /// Whether the store answers for exactly the corpus it was compared against.
    #[must_use]
    pub const fn is_current(&self) -> bool {
        self.stale.is_empty() && self.added.is_empty()
    }
}

/// A corpus, indexed: one entry per document, and the revision it was built at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CorpusIndex {
    revision: String,
    documents: Vec<IndexedDocument>,
}

impl CorpusIndex {
    /// Builds the index from a corpus read at `revision`.
    ///
    /// Documents are keyed by content hash and the entries are sorted by it, so
    /// two builds of one corpus hold the same documents in the same order. When
    /// two documents share a hash, the first in id order contributes the byte
    /// count and the sections - the same bytes answer both - and both ids become
    /// names of the one entry.
    ///
    /// The revision is the caller's claim: this crate reads no repository, so a
    /// build records what it was told and [`Self::load`] compares against what it
    /// is told. An empty revision is the caller saying it has none, which is
    /// unknown freshness rather than fresh; see `check_revision`.
    #[must_use]
    pub fn build(corpus: &Corpus, revision: &str) -> Self {
        let mut documents: BTreeMap<&str, IndexedDocument> = BTreeMap::new();
        for document in corpus.documents() {
            let entry = documents
                .entry(document.content_hash.as_str())
                .or_insert_with(|| IndexedDocument {
                    content_hash: document.content_hash.clone(),
                    bytes: document.bytes,
                    names: Vec::new(),
                    sections: document
                        .sections
                        .iter()
                        .map(|section| IndexedSection {
                            anchor: section.anchor.clone(),
                            heading: section.heading.clone(),
                            level: section.level,
                            line: section.line,
                            end_line: section.end_line,
                        })
                        .collect(),
                });
            entry.names.push(DocumentName {
                id: document.id.clone(),
                kind: document.kind,
            });
        }
        let mut documents: Vec<IndexedDocument> = documents.into_values().collect();
        for document in &mut documents {
            document.names.sort_by(|left, right| left.id.cmp(&right.id));
        }
        Self {
            revision: revision.to_owned(),
            documents,
        }
    }

    /// The revision the store was built at, or `""` when it recorded none.
    #[must_use]
    pub fn revision(&self) -> &str {
        &self.revision
    }

    /// The indexed documents, sorted by content hash.
    #[must_use]
    pub fn documents(&self) -> &[IndexedDocument] {
        &self.documents
    }

    /// The document with an exact content hash.
    #[must_use]
    pub fn document(&self, content_hash: &str) -> Option<&IndexedDocument> {
        self.documents
            .iter()
            .find(|document| document.content_hash == content_hash)
    }

    /// How many documents the index holds.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.documents.len()
    }

    /// Whether the index holds no document.
    ///
    /// A corpus that parsed holds at least one document, so an empty index is
    /// either a store that was written from nothing or one that was truncated;
    /// [`Self::parse`] refuses the second.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.documents.is_empty()
    }

    /// The canonical rendering of the index: the store's bytes.
    ///
    /// One record per line, fields joined by `FIELD` and escaped, in a fixed
    /// order - the header, the revision, the document count, then each document
    /// with its names and its sections. Nothing here reads a clock, a path or an
    /// address, which is what makes two builds of one corpus the same bytes.
    #[must_use]
    pub fn render(&self) -> String {
        let mut out = String::new();
        record(&mut out, &[HEADER, &INDEX_SCHEMA.to_string()]);
        record(&mut out, &["revision", &escape(&self.revision)]);
        record(&mut out, &["documents", &self.documents.len().to_string()]);
        for document in &self.documents {
            record(
                &mut out,
                &[
                    "document",
                    &document.content_hash,
                    &document.bytes.to_string(),
                ],
            );
            for name in &document.names {
                record(
                    &mut out,
                    &[
                        "name",
                        &document.content_hash,
                        &escape(&name.id),
                        name.kind.as_str(),
                    ],
                );
            }
            for section in &document.sections {
                record(
                    &mut out,
                    &[
                        "section",
                        &document.content_hash,
                        &escape(&section.anchor),
                        &section.level.to_string(),
                        &section.line.to_string(),
                        &section.end_line.to_string(),
                        &escape(&section.heading),
                    ],
                );
            }
        }
        out
    }

    /// The rendering as one hash, for a log line or a test that does not want to
    /// print the whole store.
    #[must_use]
    pub fn fingerprint(&self) -> String {
        crate::replen_graph::schema::digest(&self.render())
    }

    /// Writes the store under the declaration's `derived_index`, and answers the
    /// file it wrote.
    ///
    /// A store already there is read first: one built at another revision is
    /// refused by `check_revision` rather than replaced, because replacing it
    /// would be a build that silently serves another tree's documents. One built
    /// at this revision is overwritten, which is a rebuild of the same answer.
    ///
    /// A store that is a symbolic link is refused: `std::fs::write` follows a
    /// link even to a path that does not exist yet, so the write would land
    /// wherever it points. [`Self::discard`] removes the link rather than its
    /// target, and a rebuild after it writes the file.
    ///
    /// # Errors
    ///
    /// [`IndexDefect::StorePath`] when the declaration names no usable
    /// `derived_index`, or one whose directory resolves outside the workspace,
    /// [`IndexDefect::StaleIndex`] when a store there holds another revision,
    /// whatever [`Self::parse`] returns for a store that is not the shape this
    /// build writes, and [`IndexDefect::StoreIo`] when the file is a link or
    /// cannot be written.
    pub fn store(
        &self,
        root: &Path,
        declaration: &CorpusDeclaration,
    ) -> Result<PathBuf, IndexDefect> {
        let path = store_path(root, declaration)?;
        refuse_linked_store(&path)?;
        if path.exists() {
            let held = read_store(&path)?;
            check_revision(&held.revision, &self.revision)?;
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| IndexDefect::StoreIo {
                path: parent.display().to_string(),
                detail: error.to_string(),
            })?;
        }
        std::fs::write(&path, self.render()).map_err(|error| IndexDefect::StoreIo {
            path: path.display().to_string(),
            detail: error.to_string(),
        })?;
        Ok(path)
    }

    /// Reads the store back, refusing one built at another revision.
    ///
    /// A store that is a symbolic link is refused for the same reason a write
    /// refuses one: the bytes would be read from wherever the link points, and
    /// answered under this workspace's name.
    ///
    /// # Errors
    ///
    /// [`IndexDefect::StorePath`] when the declaration names no usable
    /// `derived_index`, or one whose directory resolves outside the workspace,
    /// [`IndexDefect::MissingStore`] when there is no file,
    /// [`IndexDefect::StaleIndex`] when the store holds another revision,
    /// [`IndexDefect::StoreIo`] when the file is a link, and whatever
    /// [`Self::parse`] returns for bytes that are not this build's store.
    pub fn load(
        root: &Path,
        declaration: &CorpusDeclaration,
        wanted: &str,
    ) -> Result<Self, IndexDefect> {
        let path = store_path(root, declaration)?;
        refuse_linked_store(&path)?;
        let store = read_store(&path)?;
        check_revision(&store.revision, wanted)?;
        Ok(store)
    }

    /// Removes the store, and answers whether there was one.
    ///
    /// This is the recovery procedure the refusals name, and it is this narrow
    /// on purpose: it removes the one file this module writes, never the
    /// directory, because `derived_index` is shared with the graph
    /// (`index/graph.db` under the marker) and a rebuild of one store is not a reason to
    /// delete the other.
    ///
    /// The directory is resolved before the file is named, so a `derived_index`
    /// that is a link out of the workspace is refused rather than followed: a
    /// recovery that deletes anywhere is worse than the store it repairs.
    ///
    /// # Errors
    ///
    /// [`IndexDefect::StorePath`] when the declaration names no usable
    /// `derived_index`, or one whose directory resolves outside the workspace,
    /// and [`IndexDefect::StoreIo`] when the file is there and cannot be
    /// removed.
    pub fn discard(root: &Path, declaration: &CorpusDeclaration) -> Result<bool, IndexDefect> {
        let path = store_path(root, declaration)?;
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(IndexDefect::StoreIo {
                path: path.display().to_string(),
                detail: error.to_string(),
            }),
        }
    }

    /// What the store and `corpus` disagree about, one entry per content hash.
    ///
    /// A document is current when the corpus holds its hash **and** the same
    /// names for it - the id and the kind - because an id that disappeared is a
    /// name the index would answer with a path that is no longer there, and a
    /// kind that changed is an answer that would classify the document as
    /// something the declaration no longer says it is. Both are stale even
    /// though the bytes are not. The comparison is by hash, so one file reached
    /// through two roots is one entry and one rebuild, not two.
    #[must_use]
    pub fn staleness(&self, corpus: &Corpus) -> Staleness {
        let mut current: BTreeMap<&str, Vec<(&str, DocKind)>> = BTreeMap::new();
        for document in corpus.documents() {
            current
                .entry(document.content_hash.as_str())
                .or_default()
                .push((document.id.as_str(), document.kind));
        }
        for names in current.values_mut() {
            names.sort_unstable();
        }
        let mut stale: Vec<DocumentChange> = Vec::new();
        let mut unchanged = 0;
        for document in &self.documents {
            let names: Vec<(&str, DocKind)> = document
                .names
                .iter()
                .map(|name| (name.id.as_str(), name.kind))
                .collect();
            match current.get(document.content_hash.as_str()) {
                Some(found) if *found == names => unchanged += 1,
                _ => stale.push(DocumentChange {
                    content_hash: document.content_hash.clone(),
                    ids: document.ids().into_iter().map(str::to_owned).collect(),
                }),
            }
        }
        let mut added: Vec<DocumentChange> = Vec::new();
        for (content_hash, names) in &current {
            if self.document(content_hash).is_some() {
                continue;
            }
            added.push(DocumentChange {
                content_hash: (*content_hash).to_owned(),
                ids: names.iter().map(|(id, _)| (*id).to_owned()).collect(),
            });
        }
        Staleness {
            stale,
            added,
            unchanged,
        }
    }

    /// Parses a store's bytes.
    ///
    /// # Errors
    ///
    /// [`IndexDefect::UnsupportedStore`] when the header names a schema this
    /// build does not read, and [`IndexDefect::MalformedStore`] naming the line
    /// when a record is not one this build writes, when a name or a section does
    /// not follow the document it belongs to, or when the declared document count
    /// and the records disagree - a store truncated by a crash is the last case.
    pub fn parse(text: &str, path: &Path) -> Result<Self, IndexDefect> {
        let mut lines = text.lines().enumerate();
        let (revision, declared) = parse_header(&mut lines, path)?;
        let mut documents: Vec<IndexedDocument> = Vec::new();
        let mut current: Option<IndexedDocument> = None;
        for (offset, line) in lines {
            // `lines()` counts from zero and a reader counts from one; the
            // refusal names the line the file has.
            let number = offset + 1;
            let fields: Vec<&str> = line.split(FIELD).collect();
            match fields.first().copied() {
                Some("document") => {
                    documents.extend(current.take());
                    current = Some(parse_document(&fields, number, path)?);
                }
                Some("name") => {
                    let document = current.as_mut().ok_or_else(|| {
                        malformed(path, number, "a name record does not follow a document")
                    })?;
                    push_name(document, &fields, number, path)?;
                }
                Some("section") => {
                    let document = current.as_mut().ok_or_else(|| {
                        malformed(path, number, "a section record does not follow a document")
                    })?;
                    push_section(document, &fields, number, path)?;
                }
                _ => {
                    return Err(malformed(
                        path,
                        number,
                        format!("`{line}` is not a record this store holds"),
                    ));
                }
            }
        }
        documents.extend(current.take());
        if documents.len() != declared {
            return Err(malformed(
                path,
                text.lines().count(),
                format!(
                    "the store declares {declared} documents and holds {}",
                    documents.len()
                ),
            ));
        }
        Ok(Self {
            revision,
            documents,
        })
    }
}

/// The header, the revision and the declared document count of a store.
fn parse_header<'a>(
    lines: &mut impl Iterator<Item = (usize, &'a str)>,
    path: &Path,
) -> Result<(String, usize), IndexDefect> {
    let Some((offset, header)) = lines.next() else {
        return Err(malformed(path, 0, "the store is empty"));
    };
    let fields: Vec<&str> = header.split(FIELD).collect();
    let [HEADER, version] = fields.as_slice() else {
        return Err(malformed(
            path,
            offset + 1,
            format!("`{header}` is not the header this store writes"),
        ));
    };
    let version = version.parse::<u32>().map_err(|error| {
        malformed(
            path,
            offset + 1,
            format!("`{version}` is not a schema version: {error}"),
        )
    })?;
    if version != INDEX_SCHEMA {
        return Err(IndexDefect::UnsupportedStore {
            found: version,
            supported: INDEX_SCHEMA,
        });
    }
    let Some((offset, line)) = lines.next() else {
        return Err(malformed(
            path,
            offset + 1,
            "the store ends without a revision record",
        ));
    };
    let Some(revision) = value_of(line, "revision") else {
        return Err(malformed(
            path,
            offset + 1,
            format!("`{line}` is not the revision record"),
        ));
    };
    let Some((offset, line)) = lines.next() else {
        return Err(malformed(
            path,
            offset + 1,
            "the store ends without a document count",
        ));
    };
    let declared = value_of(line, "documents")
        .ok_or_else(|| {
            malformed(
                path,
                offset + 1,
                format!("`{line}` is not the document count"),
            )
        })?
        .parse::<usize>()
        .map_err(|error| {
            malformed(
                path,
                offset + 1,
                format!("the document count is not a number: {error}"),
            )
        })?;
    Ok((unescape(revision), declared))
}

/// One `document` record: the hash and the byte count.
fn parse_document(
    fields: &[&str],
    line: usize,
    path: &Path,
) -> Result<IndexedDocument, IndexDefect> {
    let [_, content_hash, bytes] = fields else {
        return Err(malformed(
            path,
            line,
            "a document record carries a hash and a byte count",
        ));
    };
    let bytes = bytes.parse::<usize>().map_err(|error| {
        malformed(
            path,
            line,
            format!("`{bytes}` is not a byte count: {error}"),
        )
    })?;
    Ok(IndexedDocument {
        content_hash: (*content_hash).to_owned(),
        bytes,
        names: Vec::new(),
        sections: Vec::new(),
    })
}

/// One `name` record, appended to the document it names.
fn push_name(
    document: &mut IndexedDocument,
    fields: &[&str],
    line: usize,
    path: &Path,
) -> Result<(), IndexDefect> {
    let [_, content_hash, id, kind] = fields else {
        return Err(malformed(
            path,
            line,
            "a name record carries a hash, an id and a kind",
        ));
    };
    if *content_hash != document.content_hash {
        return Err(malformed(
            path,
            line,
            format!("a name record names `{content_hash}`, which is not the document before it"),
        ));
    }
    let kind = kind_of(kind).ok_or_else(|| {
        malformed(
            path,
            line,
            format!("`{kind}` is not a document kind this build writes"),
        )
    })?;
    document.names.push(DocumentName {
        id: unescape(id),
        kind,
    });
    Ok(())
}

/// One `section` record, appended to the document it belongs to.
fn push_section(
    document: &mut IndexedDocument,
    fields: &[&str],
    line: usize,
    path: &Path,
) -> Result<(), IndexDefect> {
    let [
        _,
        content_hash,
        anchor,
        level_field,
        line_field,
        end_field,
        heading,
    ] = fields
    else {
        return Err(malformed(
            path,
            line,
            "a section record carries a hash, an anchor, a level, two lines and a heading",
        ));
    };
    if *content_hash != document.content_hash {
        return Err(malformed(
            path,
            line,
            format!("a section record names `{content_hash}`, which is not the document before it"),
        ));
    }
    let number = |value: &str, field: &str| {
        value
            .parse::<u32>()
            .map_err(|error| malformed(path, line, format!("`{value}` is not a {field}: {error}")))
    };
    let level = u8::try_from(number(level_field, "heading level")?).map_err(|error| {
        malformed(
            path,
            line,
            format!("the heading level does not fit a byte: {error}"),
        )
    })?;
    document.sections.push(IndexedSection {
        anchor: unescape(anchor),
        heading: unescape(heading),
        level,
        line: number(line_field, "line")?,
        end_line: number(end_field, "line")?,
    });
    Ok(())
}

/// The value of a two-field record whose first field is `tag`.
///
/// A record with a third field is not this record: the count line carries a
/// number, and a line carrying more than the header and the value is a store
/// this build did not write.
fn value_of<'a>(line: &'a str, tag: &str) -> Option<&'a str> {
    let mut fields = line.split(FIELD);
    let found = fields.next()?;
    let value = fields.next()?;
    if found != tag || fields.next().is_some() {
        return None;
    }
    Some(value)
}

/// The kind a store record names, or `None` when it names none.
///
/// The inverse of [`DocKind::as_str`], written here rather than reached through
/// `serde`: the store is a line format, and a field that parsed through a
/// second deserialiser would be a second rule for what the declaration's kind
/// spelling is.
fn kind_of(text: &str) -> Option<DocKind> {
    match text {
        "adr" => Some(DocKind::Adr),
        "wiki" => Some(DocKind::Wiki),
        "coverage" => Some(DocKind::Coverage),
        "other" => Some(DocKind::Other),
        _ => None,
    }
}

/// Refuses a store built at another revision.
///
/// The rule is `replen-graph`'s, and it is stated the same way: a store that
/// recorded a revision and a caller that names one must agree, or the answer is
/// about another tree and is refused with both revisions named. A side that
/// names none is **unknown** rather than fresh - the guard cannot disagree with
/// a fact nobody stated - so it compares only when both sides name one. That is
/// the same asymmetry `GraphError::StaleGraph` has against a graph whose
/// indexer never stamped it: refusing an unstamped store would make it
/// unusable, and calling it fresh would be the lie.
fn check_revision(held: &str, wanted: &str) -> Result<(), IndexDefect> {
    if held.is_empty() || wanted.is_empty() || held == wanted {
        return Ok(());
    }
    Err(IndexDefect::StaleIndex {
        held: held.to_owned(),
        wanted: wanted.to_owned(),
    })
}

/// The path the store lives at, refusing a declaration that names no usable one.
///
/// [`CorpusDeclaration::parse`] validates `derived_index` already, and this
/// repeats the rule because the write is the act that touches the filesystem:
/// the declaration's fields are public, so a value that did not come through
/// `parse` is reachable, and a path a rebuild writes is a path a rebuild can
/// delete.
///
/// The rule has two halves, because a path has two readings. The declaration's
/// **components** are checked first - not empty, not absolute, every component a
/// name rather than a climb, at least one name - which is what refuses `.` and
/// `..`. The **filesystem** is checked second, because `index` is one `Normal`
/// component whether it is a directory or a link to `/etc`: the directory is
/// resolved and refused when its resolution is not below the resolved workspace,
/// the way [`Corpus::read`] refuses a root. Without the second half a
/// declaration could point [`CorpusIndex::discard`] - the recovery every refusal
/// in this module names - at any file the process can write.
fn store_path(root: &Path, declaration: &CorpusDeclaration) -> Result<PathBuf, IndexDefect> {
    let declared = declaration.derived_index.trim();
    let parsed = Path::new(declared);
    let relative = !declared.is_empty()
        && !parsed.is_absolute()
        && parsed
            .components()
            .all(|component| matches!(component, Component::Normal(_) | Component::CurDir))
        && parsed
            .components()
            .any(|component| matches!(component, Component::Normal(_)));
    if !relative {
        return Err(IndexDefect::StorePath {
            path: declaration.derived_index.clone(),
        });
    }
    let directory = root.join(declared);
    let workspace = std::fs::canonicalize(root).map_err(|error| IndexDefect::StoreIo {
        path: root.display().to_string(),
        detail: error.to_string(),
    })?;
    let resolved = resolve_nearest(&directory).map_err(|error| IndexDefect::StoreIo {
        path: directory.display().to_string(),
        detail: error.to_string(),
    })?;
    // `starts_with` is component-wise, so `/ws2` is not below `/ws`. Equality is
    // refused as well: a directory that resolves to the workspace root is the
    // `.` this function refuses by name, reached through a link.
    if resolved == workspace || !resolved.starts_with(&workspace) {
        return Err(IndexDefect::StorePath {
            path: declaration.derived_index.clone(),
        });
    }
    Ok(directory.join(INDEX_FILE))
}

/// Refuses a store file that is a symbolic link.
///
/// [`store_path`] resolves the store's **directory**, and this is the file
/// inside it. Every operation that names the file follows a link: `Path::exists`
/// follows one, so a link to a path that is not there reads as "no store" and
/// skips the revision check, and `std::fs::write` follows one even to a path
/// that does not exist, so the write creates the file wherever it points. A
/// write that lands outside the workspace is the same escape the directory rule
/// closes; a read is refused for the reason the corpus refuses a root that
/// resolves outside - bytes from elsewhere answered under this workspace's name
/// is the provenance lie this module exists to prevent.
///
/// [`CorpusIndex::discard`] is exempt on purpose: it is the recovery, and
/// `remove_file` removes a link rather than its target, so the discard a refusal
/// names clears the link and the rebuild after it writes the file.
fn refuse_linked_store(path: &Path) -> Result<(), IndexDefect> {
    let linked =
        std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_symlink());
    if !linked {
        return Ok(());
    }
    Err(IndexDefect::StoreIo {
        path: path.display().to_string(),
        detail: String::from(
            "the store is a symbolic link, and a derived store is a file: a write through a \
             link lands wherever it points; delete the index and rebuild",
        ),
    })
}

/// Resolves `path`, following links in the nearest ancestor that exists.
///
/// [`std::fs::canonicalize`] fails on a path whose leaf is not there, and the
/// store's directory is created by the write, so the nearest existing ancestor
/// is what is resolved. That is where a link can hide - the components below it
/// do not exist yet and cannot be one - and the resolved ancestor is rejoined
/// with the missing names so the caller compares a whole path.
///
/// A component that **is** a link and does not resolve is refused rather than
/// treated as missing. `canonicalize` follows the link and answers `NotFound`
/// for a target that is not there, so the walk above would rejoin the component
/// and hand back a path whose directory is a dangling link: containment passes,
/// [`CorpusIndex::store`] then dies at `create_dir_all` with `EEXIST`, and
/// [`CorpusIndex::discard`] answers `Ok(false)` while the planted link survives,
/// so the recovery every refusal in this module names cannot clear it. The link
/// is visible here, so it is named here, and the refusal says to remove it.
fn resolve_nearest(path: &Path) -> std::io::Result<PathBuf> {
    let mut missing: Vec<&std::ffi::OsStr> = Vec::new();
    let mut candidate = path;
    loop {
        match std::fs::canonicalize(candidate) {
            Ok(resolved) => {
                let mut resolved = resolved;
                for name in missing.iter().rev() {
                    resolved.push(name);
                }
                return Ok(resolved);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if is_dangling_link(candidate) {
                    return Err(std::io::Error::other(format!(
                        "`{}` is a symbolic link that does not resolve, so nothing below it \
                         can be written or cleared; remove the link and rebuild",
                        candidate.display()
                    )));
                }
                let (Some(name), Some(parent)) = (candidate.file_name(), candidate.parent()) else {
                    return Err(error);
                };
                missing.push(name);
                candidate = parent;
            }
            Err(error) => return Err(error),
        }
    }
}

/// Whether `path` exists and is a symbolic link, whatever it points at.
///
/// `symlink_metadata` does not follow the link, which is the whole point: a link
/// whose target is missing is invisible to `canonicalize` (it answers
/// `NotFound`, the same as a name that is not there) and visible here.
fn is_dangling_link(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_symlink())
}

/// Reads and parses the store at `path`.
fn read_store(path: &Path) -> Result<CorpusIndex, IndexDefect> {
    let text = std::fs::read_to_string(path).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => IndexDefect::MissingStore {
            path: path.display().to_string(),
        },
        _ => IndexDefect::StoreIo {
            path: path.display().to_string(),
            detail: error.to_string(),
        },
    })?;
    CorpusIndex::parse(&text, path)
}

/// A malformed-store refusal naming the line, 1-based, or 0 for "before the
/// first record".
fn malformed(path: &Path, number: usize, detail: impl Into<String>) -> IndexDefect {
    let line = if number == 0 {
        String::from("the start of the file")
    } else {
        format!("line {number}")
    };
    IndexDefect::MalformedStore {
        path: path.display().to_string(),
        detail: format!("{line}: {}", detail.into()),
    }
}

/// Appends one record: its fields joined by [`FIELD`] and a newline.
fn record(out: &mut String, fields: &[&str]) {
    for (position, value) in fields.iter().enumerate() {
        if position > 0 {
            out.push(FIELD);
        }
        out.push_str(value);
    }
    out.push('\n');
}

/// Escapes a value so it cannot forge a field or a record boundary.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            FIELD => out.push_str("\\u001f"),
            other => out.push(other),
        }
    }
    out
}

/// The inverse of [`escape`].
///
/// Total: an escape this build never writes is kept as the two characters it
/// is, so a value round-trips whatever it holds. Nothing here can fail, which is
/// why a malformed store is refused by the record shape and not by this.
fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut characters = text.chars();
    while let Some(character) = characters.next() {
        if character != '\\' {
            out.push(character);
            continue;
        }
        match characters.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('u') => {
                let digits: String = characters.by_ref().take(4).collect();
                let escaped = u32::from_str_radix(&digits, 16)
                    .ok()
                    .and_then(char::from_u32);
                if let Some(escaped) = escaped {
                    out.push(escaped);
                } else {
                    out.push_str("\\u");
                    out.push_str(&digits);
                }
            }
            // A backslash before anything else, and a backslash at the end, are
            // both the character itself: `escape` writes `\\` for a literal one,
            // so this arm only sees a store written by something else.
            Some('\\') | None => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
        }
    }
    out
}

/// Why an index could not be written or read.
///
/// Every variant names the thing it refused - the revision, the path, the line -
/// so a reader is sent to the act that fixes it, which for a derived store is
/// always [`CorpusIndex::discard`] and a rebuild.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IndexDefect {
    /// The store was built at another revision than the caller's.
    StaleIndex {
        /// The revision the store holds.
        held: String,
        /// The revision the caller is at.
        wanted: String,
    },
    /// The store announces a schema this build does not read.
    UnsupportedStore {
        /// The version the store announces.
        found: u32,
        /// The version this build writes.
        supported: u32,
    },
    /// The store is not the shape this build writes.
    MalformedStore {
        /// The store's path.
        path: String,
        /// Which line, and what the parser objected to.
        detail: String,
    },
    /// There is no store at the path the declaration names.
    MissingStore {
        /// The path that was looked in.
        path: String,
    },
    /// The store could not be read or written.
    StoreIo {
        /// The path.
        path: String,
        /// The operating system's reason.
        detail: String,
    },
    /// The declaration names no `derived_index`, or one a store may not be
    /// written to.
    StorePath {
        /// The value the declaration holds.
        path: String,
    },
}

impl IndexDefect {
    /// The code this refusal carries, from the closed set in `docs/errors.md`.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::StaleIndex { .. } => "state.conflict",
            Self::UnsupportedStore { .. } | Self::MalformedStore { .. } => "schema.invalid",
            Self::MissingStore { .. } => "path.not_found",
            Self::StoreIo { .. } => "path.invalid",
            Self::StorePath { .. } => "path.outside_workspace",
        }
    }
}

impl fmt::Display for IndexDefect {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::StaleIndex { held, wanted } => write!(
                formatter,
                "the corpus index was built from revision {held} and the tree is at {wanted}; \
                 delete the index and rebuild rather than serve another tree's documents"
            ),
            Self::UnsupportedStore { found, supported } => write!(
                formatter,
                "the corpus index store is version {found}, which this build does not read: it \
                 writes version {supported}; delete the index and rebuild"
            ),
            Self::MalformedStore { path, detail } => write!(
                formatter,
                "the corpus index store at `{path}` is not a store this build wrote ({detail}); \
                 delete the index and rebuild"
            ),
            Self::MissingStore { path } => write!(
                formatter,
                "there is no corpus index store at `{path}`; build it"
            ),
            Self::StoreIo { path, detail } => write!(
                formatter,
                "the corpus index store at `{path}` could not be used ({detail})"
            ),
            Self::StorePath { path } if path.is_empty() => write!(
                formatter,
                "the corpus declaration names no `derived_index`, so the corpus index has no \
                 place to live"
            ),
            Self::StorePath { path } => write!(
                formatter,
                "the corpus declaration's `derived_index` names `{path}`, which is not a \
                 repository-relative path to a directory below the workspace root"
            ),
        }
    }
}

impl std::error::Error for IndexDefect {}
