//! The seam an extractor plugs into.
//!
//! This crate walks, hashes, invalidates and writes. It does not parse, and the
//! boundary is a trait rather than a module so that the parser can be replaced
//! without touching the loop: `replen-extract` (K3.4) implements [`Extractor`], and
//! the tests here implement it in twenty lines.
//!
//! # What an extractor may and may not say
//!
//! It returns **definitions**, **raw references** and **imports**. It does not
//! return resolved edges: a reference names a target by the key the extractor
//! believes the target has, and the indexer wires it only when that key belongs
//! to a symbol it knows. Everything else is counted as unresolved and dropped,
//! because resolution is `replen-resolve`'s item (K3.6) and a reference this crate
//! cannot wire is not evidence of an edge.
//!
//! The confidence an edge gets is therefore fixed here and is never `exact`:
//! [`crate::replen_graph::EdgeSource::heuristic`] with [`crate::replen_graph::Provenance::TreeSitter`].
//! The graph refuses an exact edge without a precise source, and this crate has
//! no precise source, so the type system keeps the promise rather than a comment.
//!
//! # The version
//!
//! [`Extractor::version`] is not decoration. A grammar bump, a query rewrite or
//! a fix to the visibility heuristic changes the rows an extractor produces for
//! bytes that did not change, so a hash comparison would keep the stale rows
//! forever. A version that differs from the one recorded on the last pass forces
//! a full re-parse, and the reason is reported once - once, because the new
//! version is recorded when the pass finishes.
//!
//! # The real extractor
//!
//! [`OutlineExtractor`] is the production implementation: it runs
//! `crate::replen_extract::extract` over the bytes and maps the outline onto this seam's
//! three shapes. It is the reason a real index produces test nodes at all - the
//! line extractor below is a test double, and an indexer wired to nothing but a
//! double answers `suite = 0` for every workspace.
//!
//! It draws the outline's *own* edges as references whose target key is already
//! known, so the writer wires them without a resolver, and it passes the
//! outline's unresolved names through as [`UnresolvedReference`] rather than
//! dropping them: a test that calls a function in another file is not fully
//! attributed, and the graph reader needs the name to say so.
//!
//! What it deliberately leaves empty is [`Extraction::imports`]: an outline's
//! import is a language spelling (`crate::replen_index::inner`, `from .store`, `./store`),
//! not a project-relative path, and mapping one to the other is the resolver's
//! work (K3.6). Guessing would mark the wrong files stale.

use crate::replen_extract::{Language, Outline, extract};
use crate::replen_graph::{EdgeKind, OccurrenceDraft, ProjectKey, SymbolDraft};

use crate::replen_index::error::IndexError;

/// One file's bytes, as an extractor sees them.
#[derive(Debug)]
pub struct Source<'a> {
    /// The project the file belongs to.
    pub project: &'a crate::replen_graph::ProjectKey,
    /// The project-relative path, with `/` separators.
    pub path: &'a str,
    /// The language discovery attributed the file to.
    pub language: &'a str,
    /// The file's text.
    ///
    /// Lossily decoded: a file that is not valid UTF-8 in one byte still has
    /// definitions, and refusing the whole file would hide them. Discovery
    /// already refused the files that are binary, so this is a mangled source
    /// file rather than a PNG.
    pub text: &'a str,
}

/// One reference, before resolution.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct RawReference {
    /// The project-local key of the symbol that does the referencing.
    pub src: String,
    /// The project-local key of the symbol that is referenced.
    pub target: String,
    /// What the reference does.
    pub kind: EdgeKind,
    /// The zero-based line the reference was seen on.
    pub line: u32,
}

/// One name a file wrote and could not resolve to a definition it names.
///
/// The extractor is the only thing that knows a call was written and dropped:
/// a reference with no target cannot become an edge, and a writer that abandoned
/// it silently would leave the graph claiming a test is fully attributed. The
/// indexer records these per file under the graph's `meta` rows so the reader
/// can name a `cross_file` blind spot.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct UnresolvedReference {
    /// The project-local key of the symbol that wrote the name.
    pub from: String,
    /// The name as written, reduced to its last segment.
    pub name: String,
    /// The zero-based line the name was written on.
    pub line: u32,
}

/// What an extractor found in one file.
#[derive(Clone, Debug, Default)]
pub struct Extraction {
    /// The definitions.
    pub symbols: Vec<SymbolDraft>,
    /// The sites the definitions were found at.
    ///
    /// The extractor emits these because it is the only thing that knows a
    /// definition's range: a [`SymbolDraft`]'s range is private, so the indexer
    /// cannot reconstruct one. A reference with no target is not an occurrence
    /// this crate can write - an occurrence names a symbol row - so unresolved
    /// references stay in [`Extraction::references`] and are counted, not
    /// stored.
    pub occurrences: Vec<OccurrenceDraft>,
    /// The references, unresolved.
    pub references: Vec<RawReference>,
    /// The names the extractor could not resolve and chose to report.
    ///
    /// Not the same list as a [`RawReference`] whose target the indexer does not
    /// know: that one named a key the extractor believed in, and the indexer
    /// refused it. These are names the extractor itself could not turn into a
    /// key - a call in another file - and they carry the writer's identity so
    /// the reader can name the file that lost the edge.
    pub unresolved: Vec<UnresolvedReference>,
    /// The project-relative paths this file imports.
    ///
    /// The indexer uses them for one thing: when this file changes, the files
    /// that import it are marked stale. It does not follow them, does not
    /// resolve them, and does not require them to exist - an import of a file
    /// outside the project is a fact about the file, not an edge.
    pub imports: Vec<String>,
}

/// Turns a file's bytes into symbols, references and imports.
pub trait Extractor {
    /// The version of this extractor's rules.
    ///
    /// A change to it forces a full re-parse. It is a string rather than a
    /// number so a grammar version (`tree-sitter-rust 0.24`) can be recorded
    /// without a second field.
    fn version(&self) -> &str;

    /// Extract one file.
    ///
    /// # Errors
    ///
    /// Returns [`IndexError::Extract`] when the file cannot be parsed. A file
    /// one language cannot parse is that file's failure, not the pass's: the
    /// caller records it and carries on.
    fn extract(&self, source: &Source<'_>) -> Result<Extraction, IndexError>;
}

/// The version of the extraction rules [`OutlineExtractor`] applies.
///
/// The marker `1` is bumped by hand when a query or a heuristic changes what an
/// unchanged file produces. The tree-sitter release is appended because a
/// runtime bump changes how every grammar parses, and a version that forgot it
/// would keep rows the new runtime would not produce. The pass compares the
/// whole string with the one it recorded and re-parses every file when they
/// differ, which is the only repair a hash cannot trigger: the bytes did not
/// move and the rows should have.
#[must_use]
pub fn extraction_version() -> &'static str {
    static VERSION: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    VERSION.get_or_init(|| {
        format!(
            "replen-extract/1+treesitter-{}",
            crate::replen_extract::TREE_SITTER_VERSION
        )
    })
}

/// The production extractor: `replen-extract`'s tree-sitter outline, behind this
/// crate's seam.
///
/// One file in, three shapes out, and every edge the outline already knows the
/// identity of. Nothing here resolves a name: the outline draws an edge only
/// when the target is a definition in the same file, and the rest arrives as an
/// [`UnresolvedReference`] for the reader to name.
///
/// A file whose extension no grammar reads is refused by name rather than
/// indexed as an empty outline. The pass records the refusal in
/// [`PassReport::failed`](crate::replen_index::PassReport) and, because a pass that lost a
/// file cannot claim the whole tree, withholds the commit stamp.
#[derive(Clone, Copy, Debug, Default)]
pub struct OutlineExtractor;

impl Extractor for OutlineExtractor {
    fn version(&self) -> &str {
        extraction_version()
    }

    fn extract(&self, source: &Source<'_>) -> Result<Extraction, IndexError> {
        let language = Language::from_path(source.path).ok_or_else(|| IndexError::Extract {
            path: source.path.to_owned(),
            reason: format!(
                "no grammar in this build reads `{}`; discovery declared it as `{}`",
                source.path, source.language
            ),
        })?;
        let outline =
            extract(language, source.path, source.text).map_err(|error| IndexError::Extract {
                path: source.path.to_owned(),
                reason: error.to_string(),
            })?;
        Self::drafts(&outline, source.project).map_err(|error| IndexError::Extract {
            path: source.path.to_owned(),
            reason: error.to_string(),
        })
    }
}

impl OutlineExtractor {
    /// The seam's shapes for one outline.
    ///
    /// A `use`-style edge the outline resolved is a reference whose target is a
    /// key the graph will hold, which is exactly what the indexer wires. The
    /// containment edges travel the same way: a container's key is spelled by
    /// the same outline.
    fn drafts(
        outline: &Outline,
        project: &ProjectKey,
    ) -> Result<Extraction, crate::replen_extract::ExtractError> {
        let drafts = outline.drafts(project)?;
        let mut found = Extraction::default();
        for edge in drafts.edges {
            found.references.push(RawReference {
                src: edge.src().key().to_owned(),
                target: edge.dst().key().to_owned(),
                kind: edge.kind(),
                line: edge.site().map_or(0, |site| site.line),
            });
        }
        found.symbols = drafts.symbols;
        found.occurrences = drafts.occurrences;
        found.unresolved = drafts
            .unresolved
            .into_iter()
            .map(|row| UnresolvedReference {
                from: row.from.key().to_owned(),
                name: row.name,
                line: row.line,
            })
            .collect();
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_graph::{OccurrenceRole, ProjectKey, Provenance, Range, SymbolKind};

    /// The smallest extractor that is still an extractor: one symbol per
    /// `sym <name>` line, one reference per `ref <from> <to>`, one import per
    /// `import <path>` line.
    struct Lines;

    impl Extractor for Lines {
        fn version(&self) -> &'static str {
            "lines-1"
        }

        fn extract(&self, source: &Source<'_>) -> Result<Extraction, IndexError> {
            let mut found = Extraction::default();
            for (index, line) in source.text.lines().enumerate() {
                let line_number = u32::try_from(index).unwrap_or(0);
                let mut words = line.split_whitespace();
                match words.next() {
                    Some("sym") => {
                        let Some(name) = words.next() else {
                            continue;
                        };
                        let range = Range::point(line_number, 0);
                        let symbol = SymbolDraft::new(
                            source.project,
                            crate::replen_graph::local_key(source.path, name),
                            name,
                            SymbolKind::Function,
                            source.path,
                            range,
                        )?;
                        found.occurrences.push(OccurrenceDraft::new(
                            source.project,
                            source.path,
                            symbol.symbol_ref()?,
                            OccurrenceRole::Definition,
                            range,
                            Provenance::TreeSitter,
                        )?);
                        found.symbols.push(symbol);
                    }
                    Some("ref") => {
                        let (Some(from), Some(to)) = (words.next(), words.next()) else {
                            continue;
                        };
                        found.references.push(RawReference {
                            src: crate::replen_graph::local_key(source.path, from),
                            target: to.to_owned(),
                            kind: EdgeKind::Calls,
                            line: line_number,
                        });
                    }
                    Some("import") => {
                        if let Some(path) = words.next() {
                            found.imports.push(path.to_owned());
                        }
                    }
                    _ => {}
                }
            }
            Ok(found)
        }
    }

    #[test]
    fn the_test_extractor_reads_the_three_line_kinds() -> Result<(), Box<dyn std::error::Error>> {
        let project = ProjectKey::parse("core")?;
        let text = "sym a\nref a src/b.rs#b\nimport src/b.rs\n";
        let extraction = Lines.extract(&Source {
            project: &project,
            path: "src/a.rs",
            language: "rust",
            text,
        })?;
        assert_eq!(extraction.symbols.len(), 1);
        assert_eq!(extraction.references.len(), 1);
        assert_eq!(extraction.imports, vec![String::from("src/b.rs")]);
        assert_eq!(extraction.references[0].src, "src/a.rs#a");
        assert_eq!(extraction.references[0].target, "src/b.rs#b");
        Ok(())
    }
}
