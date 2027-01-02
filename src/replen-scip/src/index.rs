//! Reading a SCIP index, defensively.
//!
//! # What is read, and what is not
//!
//! A SCIP index is a protobuf `Index`: metadata, a list of documents, and the
//! external symbols the index references but does not define. This module
//! decodes those bytes through the `scip` binding - the generated types for the
//! protocol - and converts them into this crate's own vocabulary. It does not
//! read an indexer's text output: `scip print` is a debugging format with no
//! version, and a parser for it would be a second schema nobody maintains.
//!
//! # Why decoding is a separate step from importing
//!
//! Because the two fail differently. A decode failure means the file is not an
//! index, and there is nothing to do with it. An import failure means the index
//! is readable and something about one document is wrong. Keeping them apart
//! lets the caller report "the index is unreadable, run the indexer again"
//! without having started to write rows.
//!
//! # What is refused rather than guessed
//!
//! - **A protocol version this build does not know.** [`KNOWN_VERSION`] is the
//!   only version SCIP has ever published; a larger number means a newer
//!   protocol whose field meanings may have moved.
//! - **A missing `metadata`.** The version lives there. An index without it
//!   says nothing about how to read it, and "probably the version I know" is
//!   how a range ends up pointing at the wrong token.
//! - **A range that is not a range.** Three or four elements, non-negative,
//!   end not before start. The deprecated `repeated int32` encoding is the one
//!   indexers actually emit, so it is the one that is validated hardest; the
//!   typed `single_line_range` / `multi_line_range` messages are read too,
//!   because a newer indexer may send only those.
//! - **Positions in units this build cannot convert.** A column is a count of
//!   UTF-8 bytes, UTF-16 code units or Unicode scalars depending on the
//!   indexer's implementation language ([`Encoding`]), and the graph's columns
//!   are bytes. An index that declares an encoding whose language default is
//!   not known is refused rather than assumed to be UTF-8.
//!
//! # What is kept but not acted on
//!
//! `SymbolInformation` for every symbol a document defines, and the index's
//! `external_symbols`. The first supplies a display name, a signature and a
//! fine-grained kind; the second is what an unresolved reference points at, and
//! it is deliberately *not* turned into definitions by the importer.
//!
//! # What a protobuf cannot tell you, and what does
//!
//! A protobuf message carries no total length. A file truncated exactly at a
//! field boundary is therefore a *valid shorter message*, and no reader of this
//! format can tell it from a complete one: an index whose last document was cut
//! off decodes into an index with fewer documents. What this module can do, it
//! does - the stream is pinned to the file's length before anything is read, so
//! a length prefix that promises more bytes than the file holds is refused
//! rather than read as a short field, which is where most truncation lands.
//! What closes the gap is not a parser but a producer: [`crate::replen_scip::IndexerJob`]
//! refuses a run that exited non-zero, and that check happens before the output
//! is read, so a partial file only reaches this module when an indexer reported
//! success over it. The same job unlinks the output path before it spawns, so a
//! file left there by an earlier run is never read as this run's index. A caller
//! that wants more than that has to record a digest of the index it wrote, which
//! is a contract with the indexer and not a property of the format.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::replen_graph::{OccurrenceRole, Range, SymbolKind};
use protobuf::{Enum, Message};

use crate::replen_scip::error::ScipError;

/// The only SCIP protocol version this build knows.
///
/// `UnspecifiedProtocolVersion` is `0`, and it is the value every indexer that
/// follows the specification writes. A build that sees anything else refuses
/// the file rather than reading it under the wrong assumptions.
pub const KNOWN_VERSION: i32 = 0;

/// The bits of `Occurrence.symbol_roles`.
///
/// A bitset rather than an enum because one occurrence can be several things at
/// once: a definition is also a write, and a test can be a definition. The bit
/// values are the protocol's, restated here so a caller does not have to reach
/// into `scip::types` to ask whether a symbol was defined.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct Roles(i32);

impl Roles {
    /// The symbol is defined here.
    pub const DEFINITION: i32 = 1;
    /// The occurrence imports the symbol.
    pub const IMPORT: i32 = 2;
    /// The symbol's value is written here.
    pub const WRITE: i32 = 4;
    /// The symbol's value is read here.
    pub const READ: i32 = 8;
    /// The occurrence was generated rather than written.
    pub const GENERATED: i32 = 16;
    /// The occurrence is in a test.
    pub const TEST: i32 = 32;
    /// The definition here is a declaration of a definition elsewhere.
    pub const FORWARD: i32 = 64;

    /// The roles an occurrence carries.
    #[must_use]
    pub const fn from_bits(bits: i32) -> Self {
        Self(bits)
    }

    /// The raw bitset.
    #[must_use]
    pub const fn bits(self) -> i32 {
        self.0
    }

    /// Whether a bit is set.
    #[must_use]
    pub const fn has(self, role: i32) -> bool {
        self.0 & role != 0
    }

    /// Whether the symbol is defined here.
    #[must_use]
    pub const fn definition(self) -> bool {
        self.has(Self::DEFINITION)
    }

    /// Whether the definition here is a declaration of one elsewhere.
    #[must_use]
    pub const fn forward(self) -> bool {
        self.has(Self::FORWARD)
    }

    /// Whether the occurrence imports the symbol.
    #[must_use]
    pub const fn import(self) -> bool {
        self.has(Self::IMPORT)
    }

    /// Whether the symbol's value is written here.
    #[must_use]
    pub const fn writes(self) -> bool {
        self.has(Self::WRITE)
    }

    /// Whether the symbol's value is read here.
    #[must_use]
    pub const fn reads(self) -> bool {
        self.has(Self::READ)
    }

    /// Whether the occurrence is in a test.
    #[must_use]
    pub const fn test(self) -> bool {
        self.has(Self::TEST)
    }

    /// The role the graph records for this occurrence.
    ///
    /// A forward definition is not a definition: the definition is in another
    /// document, and recording the declaration as the definition would give the
    /// symbol two rows for one identity.
    #[must_use]
    pub const fn occurrence_role(self) -> OccurrenceRole {
        if self.definition() && !self.forward() {
            OccurrenceRole::Definition
        } else if self.writes() {
            OccurrenceRole::Write
        } else if self.reads() {
            OccurrenceRole::Read
        } else {
            OccurrenceRole::Reference
        }
    }
}

/// The unit a document's columns are counted in.
///
/// The graph's columns are UTF-8 byte offsets within the line (see
/// `crate::replen_extract::span`), so a document whose indexer counted in UTF-16 or
/// UTF-32 code units needs its columns converted against the line's text. That
/// is why the importer needs the source, not just the index.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Encoding {
    /// Columns are UTF-8 byte offsets, which is what the graph stores.
    Utf8,
    /// Columns are UTF-16 code units: the JVM, .NET and JavaScript.
    Utf16,
    /// Columns are Unicode scalar values: Python.
    Utf32,
}

impl Encoding {
    /// The encoding a document declares, or the one its language implies.
    ///
    /// `declared` is `Document.position_encoding`; `0` means the indexer did
    /// not say, and the protocol's own guidance is that the indexer's
    /// implementation language decides. That guidance is a table, and this is
    /// it: byte-oriented indexers (Rust, C/C++, Go) count bytes, Python counts
    /// scalars, and the JavaScript indexers count UTF-16 units.
    ///
    /// # Errors
    ///
    /// Returns a detail string when the declaration is a value this build does
    /// not know, or when the language has no known default. Guessing UTF-8 for
    /// an unknown language would silently misplace every column after the first
    /// non-ASCII character.
    pub fn resolve(declared: i32, language: &str) -> Result<Self, String> {
        match declared {
            1 => Ok(Self::Utf8),
            2 => Ok(Self::Utf16),
            3 => Ok(Self::Utf32),
            0 => match language {
                "rust" | "cpp" | "c" | "go" => Ok(Self::Utf8),
                "python" => Ok(Self::Utf32),
                "typescript" | "javascript" | "tsx" | "jsx" => Ok(Self::Utf16),
                other => Err(format!(
                    "the document declares no position encoding and `{other}` has no \
                     default this build knows"
                )),
            },
            other => Err(format!(
                "position encoding {other} is not one this build knows"
            )),
        }
    }

    /// The encoding's name, for a report.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Utf8 => "utf8",
            Self::Utf16 => "utf16",
            Self::Utf32 => "utf32",
        }
    }

    /// Convert a column in this unit to a byte offset within `line`.
    ///
    /// `None` when the column is not a position in the line: past its end, or
    /// in the middle of a multi-unit character. The caller turns that into a
    /// [`ScipError::Column`] naming the document, because this function has no
    /// document to name.
    #[must_use]
    pub fn column_to_byte(self, line: &str, column: u32) -> Option<u32> {
        let wanted = usize::try_from(column).ok()?;
        match self {
            Self::Utf8 => {
                if wanted <= line.len() && line.is_char_boundary(wanted) {
                    Some(column)
                } else {
                    None
                }
            }
            Self::Utf16 => {
                let mut units = 0;
                for (index, character) in line.char_indices() {
                    if units == wanted {
                        return Some(byte(index));
                    }
                    units += character.len_utf16();
                    if units > wanted {
                        return None;
                    }
                }
                if units == wanted {
                    Some(byte(line.len()))
                } else {
                    None
                }
            }
            Self::Utf32 => {
                let mut scalars = 0;
                for (index, _) in line.char_indices() {
                    if scalars == wanted {
                        return Some(byte(index));
                    }
                    scalars += 1;
                }
                if scalars == wanted {
                    Some(byte(line.len()))
                } else {
                    None
                }
            }
        }
    }
}

/// A byte count as the graph stores a column, saturating at `u32::MAX`.
///
/// A line longer than four gigabytes is not a line, so saturation cannot lose a
/// real position; returning `None` would be a refusal a caller could do nothing
/// about.
fn byte(value: usize) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

/// One site in a document.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Occurrence {
    /// The SCIP symbol string the site names, verbatim.
    pub symbol: String,
    /// Where it is, in the document's own units.
    pub range: Range,
    /// The range of the definition that encloses it, when the indexer sent one.
    ///
    /// A hint, not a fact: the importer prefers it when it matches a definition
    /// and falls back to containment when it does not. A malformed one is
    /// dropped rather than refused, because it is not what a row is built from.
    pub enclosing: Option<Range>,
    /// What the site does with the symbol.
    pub roles: Roles,
}

impl Occurrence {
    /// Whether this site defines the symbol, rather than naming it.
    #[must_use]
    pub const fn defines(&self) -> bool {
        self.roles.definition() && !self.roles.forward()
    }
}

/// What an indexer says about a symbol it defines.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SymbolInfo {
    /// The SCIP symbol string, verbatim.
    pub symbol: String,
    /// What a human calls it, as the indexer spelled it.
    pub display_name: String,
    /// The fine-grained kind, when the indexer sent one this build knows.
    pub kind: Option<SymbolKind>,
    /// The declaration text, when the indexer sent one.
    pub signature: Option<String>,
    /// The documentation, joined from the indexer's paragraphs.
    pub documentation: Option<String>,
    /// The enclosing symbol for a local symbol, when the indexer sent one.
    pub enclosing: Option<String>,
}

/// One document in an index.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Document {
    /// The project-relative path, with `/` separators.
    pub path: String,
    /// The language the indexer attributed the document to.
    pub language: String,
    /// The unit the document's columns are counted in.
    pub encoding: Encoding,
    /// Every site the indexer recorded, in document order.
    pub occurrences: Vec<Occurrence>,
    /// What the indexer says about the symbols it defines here.
    pub symbols: Vec<SymbolInfo>,
}

impl Document {
    /// The sites that define a symbol.
    pub fn definitions(&self) -> impl Iterator<Item = &Occurrence> {
        self.occurrences
            .iter()
            .filter(|occurrence| occurrence.defines())
    }

    /// The sites that name a symbol without defining it.
    pub fn references(&self) -> impl Iterator<Item = &Occurrence> {
        self.occurrences
            .iter()
            .filter(|occurrence| !occurrence.defines())
    }

    /// What the indexer said about one symbol, when it said anything.
    #[must_use]
    pub fn symbol(&self, id: &str) -> Option<&SymbolInfo> {
        self.symbols.iter().find(|symbol| symbol.symbol == id)
    }
}

/// The tool that produced an index, and the arguments it ran with.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ToolVersion {
    /// The indexer's name, as it recorded itself.
    pub name: String,
    /// The indexer's version.
    pub version: String,
    /// The arguments the indexer recorded.
    pub arguments: Vec<String>,
}

/// A SCIP index, decoded and validated.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ScipIndex {
    tool: Option<ToolVersion>,
    project_root: Option<String>,
    documents: Vec<Document>,
    external: Vec<SymbolInfo>,
    symbols: BTreeMap<String, SymbolInfo>,
}

impl ScipIndex {
    /// Decode an index from its bytes.
    ///
    /// # Errors
    ///
    /// Returns [`ScipError::Decode`] when the bytes are not a protobuf `Index`,
    /// truncated input included; [`ScipError::UnsupportedVersion`] when the
    /// protocol version is not [`KNOWN_VERSION`]; [`ScipError::Encoding`] when a
    /// document's positions cannot be converted; and [`ScipError::Range`] when
    /// an occurrence's range is not a range.
    pub fn decode(bytes: &[u8]) -> Result<Self, ScipError> {
        if bytes.is_empty() {
            return Err(ScipError::Decode {
                reason: String::from("the file is empty"),
            });
        }
        // The stream is pinned to the file before anything is read, and that is
        // what makes truncation detectable. A protobuf message carries no total
        // length: an unlimited stream reads a nested message whose declared
        // length runs past the end of the buffer as a short message and reports
        // success, so half an index would decode as a whole one. Pinned, the
        // same bytes are a `LimitIncrease`, which is the refusal this crate
        // needs. See this module's header for the one case it still cannot see.
        let mut stream = protobuf::CodedInputStream::from_bytes(bytes);
        stream
            .push_limit(u64::try_from(bytes.len()).unwrap_or(u64::MAX))
            .map_err(|error| ScipError::Decode {
                reason: format!("{error}"),
            })?;
        let mut decoded = scip::types::Index::new();
        decoded
            .merge_from(&mut stream)
            .map_err(|error| ScipError::Decode {
                reason: format!("{error}"),
            })?;
        Self::from_decoded(decoded)
    }

    /// Decode an index from a file.
    ///
    /// # Errors
    ///
    /// Returns [`ScipError::Io`] when the file cannot be read, and everything
    /// [`ScipIndex::decode`] refuses.
    pub fn read(path: impl AsRef<Path>) -> Result<Self, ScipError> {
        let path = path.as_ref();
        let bytes = std::fs::read(path).map_err(|source| ScipError::Io {
            path: PathBuf::from(path),
            source,
        })?;
        Self::decode(&bytes)
    }

    /// Convert the decoded protobuf message, validating as it goes.
    fn from_decoded(decoded: scip::types::Index) -> Result<Self, ScipError> {
        let Some(metadata) = decoded.metadata.into_option() else {
            return Err(ScipError::Decode {
                reason: String::from(
                    "the index carries no metadata, so its protocol version is unknown",
                ),
            });
        };
        let version = metadata.version.value();
        if version != KNOWN_VERSION {
            return Err(ScipError::UnsupportedVersion { found: version });
        }
        let tool = metadata.tool_info.into_option().map(|info| ToolVersion {
            name: info.name,
            version: info.version,
            arguments: info.arguments,
        });
        let project_root = if metadata.project_root.is_empty() {
            None
        } else {
            Some(metadata.project_root)
        };

        let mut documents = Vec::with_capacity(decoded.documents.len());
        let mut symbols: BTreeMap<String, SymbolInfo> = BTreeMap::new();
        for document in decoded.documents {
            let converted = document_from(document)?;
            for symbol in &converted.symbols {
                symbols.insert(symbol.symbol.clone(), symbol.clone());
            }
            documents.push(converted);
        }
        let external: Vec<SymbolInfo> = decoded
            .external_symbols
            .into_iter()
            .map(symbol_from)
            .collect();
        for symbol in &external {
            symbols
                .entry(symbol.symbol.clone())
                .or_insert_with(|| symbol.clone());
        }

        Ok(Self {
            tool,
            project_root,
            documents,
            external,
            symbols,
        })
    }

    /// The indexer that produced this index, when it recorded itself.
    #[must_use]
    pub const fn tool(&self) -> Option<&ToolVersion> {
        self.tool.as_ref()
    }

    /// The absolute project root the index was built over, as a URI, when the
    /// indexer recorded one.
    #[must_use]
    pub fn project_root(&self) -> Option<&str> {
        self.project_root.as_deref()
    }

    /// Every document, in the order the indexer wrote them.
    #[must_use]
    pub fn documents(&self) -> &[Document] {
        &self.documents
    }

    /// One document by its project-relative path.
    #[must_use]
    pub fn document(&self, path: &str) -> Option<&Document> {
        self.documents.iter().find(|document| document.path == path)
    }

    /// The symbols the index references but does not define.
    ///
    /// An external symbol is a *reference target*, not a definition: it is
    /// defined in a package this index does not cover. The importer turns these
    /// into unresolved references and never into rows.
    #[must_use]
    pub fn external(&self) -> &[SymbolInfo] {
        &self.external
    }

    /// What the index says about one symbol, wherever it said it.
    #[must_use]
    pub fn symbol(&self, id: &str) -> Option<&SymbolInfo> {
        self.symbols.get(id)
    }

    /// How many definitions the index holds.
    #[must_use]
    pub fn definitions(&self) -> usize {
        self.documents
            .iter()
            .map(|document| document.definitions().count())
            .sum()
    }
}

/// Convert one document, validating its positions.
fn document_from(document: scip::types::Document) -> Result<Document, ScipError> {
    if document.relative_path.is_empty() {
        return Err(ScipError::Decode {
            reason: String::from("a document has no relative_path"),
        });
    }
    let path = document.relative_path;
    let encoding = Encoding::resolve(document.position_encoding.value(), &document.language)
        .map_err(|detail| ScipError::Encoding {
            document: path.clone(),
            detail,
        })?;
    let mut occurrences = Vec::with_capacity(document.occurrences.len());
    for occurrence in document.occurrences {
        occurrences.push(occurrence_from(occurrence, &path)?);
    }
    let symbols = document.symbols.into_iter().map(symbol_from).collect();
    Ok(Document {
        path,
        language: document.language,
        encoding,
        occurrences,
        symbols,
    })
}

/// Convert one occurrence, validating its range.
fn occurrence_from(
    occurrence: scip::types::Occurrence,
    document: &str,
) -> Result<Occurrence, ScipError> {
    let range = range_of(&occurrence.range, occurrence.typed_range.as_ref(), document)?;
    let enclosing = enclosing_of(&occurrence);
    Ok(Occurrence {
        symbol: occurrence.symbol,
        range,
        enclosing,
        roles: Roles::from_bits(occurrence.symbol_roles),
    })
}

/// The range of an occurrence, from whichever encoding the indexer used.
fn range_of(
    deprecated: &[i32],
    typed: Option<&scip::types::occurrence::Typed_range>,
    document: &str,
) -> Result<Range, ScipError> {
    if !deprecated.is_empty() {
        let at = |index: usize| -> Result<u32, ScipError> {
            let value = deprecated.get(index).copied().unwrap_or_default();
            u32::try_from(value).map_err(|_| ScipError::Range {
                document: document.to_owned(),
                detail: format!("position {index} is negative ({value})"),
            })
        };
        let built = match deprecated.len() {
            3 => Range::new(at(0)?, at(1)?, at(0)?, at(2)?),
            4 => Range::new(at(0)?, at(1)?, at(2)?, at(3)?),
            other => {
                return Err(ScipError::Range {
                    document: document.to_owned(),
                    detail: format!("a range has three or four elements and this one has {other}"),
                });
            }
        };
        return built.map_err(|error| ScipError::Range {
            document: document.to_owned(),
            detail: format!("{error}"),
        });
    }
    match typed {
        Some(scip::types::occurrence::Typed_range::SingleLineRange(range)) => positioned(
            range.line,
            range.start_character,
            range.line,
            range.end_character,
            document,
        ),
        Some(scip::types::occurrence::Typed_range::MultiLineRange(range)) => positioned(
            range.start_line,
            range.start_character,
            range.end_line,
            range.end_character,
            document,
        ),
        Some(_) => Err(ScipError::Range {
            document: document.to_owned(),
            detail: String::from(
                "the occurrence's typed range is a shape this build does not know",
            ),
        }),
        None => Err(ScipError::Range {
            document: document.to_owned(),
            detail: String::from("the occurrence carries no range"),
        }),
    }
}

/// A range from four signed positions.
fn positioned(
    start_line: i32,
    start_col: i32,
    end_line: i32,
    end_col: i32,
    document: &str,
) -> Result<Range, ScipError> {
    let convert = |value: i32, what: &str| -> Result<u32, ScipError> {
        u32::try_from(value).map_err(|_| ScipError::Range {
            document: document.to_owned(),
            detail: format!("{what} is negative ({value})"),
        })
    };
    Range::new(
        convert(start_line, "the start line")?,
        convert(start_col, "the start column")?,
        convert(end_line, "the end line")?,
        convert(end_col, "the end column")?,
    )
    .map_err(|error| ScipError::Range {
        document: document.to_owned(),
        detail: format!("{error}"),
    })
}

/// The enclosing range of an occurrence, when it parses.
///
/// Dropped rather than refused: the importer can derive the enclosing
/// definition from containment, and an index whose hint is malformed is still
/// an index whose occurrences are usable.
fn enclosing_of(occurrence: &scip::types::Occurrence) -> Option<Range> {
    let deprecated = &occurrence.enclosing_range;
    let typed = occurrence
        .typed_enclosing_range
        .as_ref()
        .and_then(|typed| match typed {
            scip::types::occurrence::Typed_enclosing_range::SingleLineEnclosingRange(range) => {
                Some((
                    range.line,
                    range.start_character,
                    range.line,
                    range.end_character,
                ))
            }
            scip::types::occurrence::Typed_enclosing_range::MultiLineEnclosingRange(range) => {
                Some((
                    range.start_line,
                    range.start_character,
                    range.end_line,
                    range.end_character,
                ))
            }
            _ => None,
        });
    if !deprecated.is_empty() {
        let values: Option<Vec<u32>> = deprecated
            .iter()
            .map(|value| u32::try_from(*value).ok())
            .collect();
        let values = values?;
        return match values.len() {
            3 => Range::new(values[0], values[1], values[0], values[2]).ok(),
            4 => Range::new(values[0], values[1], values[2], values[3]).ok(),
            _ => None,
        };
    }
    let (start_line, start_col, end_line, end_col) = typed?;
    positioned(start_line, start_col, end_line, end_col, "").ok()
}

/// Convert one symbol information message.
fn symbol_from(symbol: scip::types::SymbolInformation) -> SymbolInfo {
    let documentation = if symbol.documentation.is_empty() {
        None
    } else {
        Some(symbol.documentation.join("\n\n"))
    };
    let signature = symbol
        .signature_documentation
        .into_option()
        .map(|signature| signature.text)
        .filter(|text| !text.is_empty());
    let display_name = if symbol.display_name.is_empty() {
        String::new()
    } else {
        symbol.display_name
    };
    SymbolInfo {
        symbol: symbol.symbol,
        display_name,
        kind: kind_of(symbol.kind.value()),
        signature,
        documentation,
        enclosing: Some(symbol.enclosing_symbol).filter(|id| !id.is_empty()),
    }
}

/// Map the protocol's fine-grained kind onto the graph's vocabulary.
///
/// The protocol has more kinds than the graph has, and several of its kinds are
/// not code at all (a theorem, a grammar, a lemma). A kind this build cannot
/// place answers `None`, and the importer keeps whatever the shape implies,
/// rather than being forced into the nearest graph kind and being wrong.
fn kind_of(kind: i32) -> Option<SymbolKind> {
    use scip::types::symbol_information::Kind as Scip;
    let kind = Scip::from_i32(kind)?;
    Some(match kind {
        Scip::Module | Scip::Namespace | Scip::Package => SymbolKind::Module,
        Scip::Class | Scip::SingletonClass => SymbolKind::Class,
        Scip::Enum => SymbolKind::Enum,
        Scip::Interface | Scip::Trait | Scip::Protocol | Scip::TypeClass => SymbolKind::Trait,
        Scip::Struct | Scip::Type | Scip::TypeAlias | Scip::Union => SymbolKind::Type,
        Scip::Method | Scip::AbstractMethod | Scip::MethodSpecification | Scip::TraitMethod => {
            SymbolKind::Method
        }
        Scip::Function | Scip::Constructor | Scip::Getter | Scip::Setter | Scip::Accessor => {
            SymbolKind::Function
        }
        Scip::Constant => SymbolKind::Constant,
        Scip::Field | Scip::Property | Scip::EnumMember | Scip::Key => SymbolKind::Field,
        Scip::Macro => SymbolKind::Macro,
        Scip::Variable | Scip::Parameter => SymbolKind::Variable,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_file_is_refused_by_name() {
        let error = ScipIndex::decode(&[]);
        assert!(
            matches!(&error, Err(ScipError::Decode { reason }) if reason.contains("empty")),
            "unexpected: {error:?}"
        );
    }

    #[test]
    fn a_truncated_index_is_a_decode_error_not_a_partial_index()
    -> Result<(), Box<dyn std::error::Error>> {
        // A real index's bytes, cut at every length. The property that matters
        // is not "every cut fails" - protobuf carries no total length, so a cut
        // exactly at a field boundary is a valid shorter message - but that a
        // truncated file never decodes into something that looks complete. A
        // prefix is allowed; a whole is not.
        let mut index = scip::types::Index::new();
        let mut metadata = scip::types::Metadata::new();
        metadata.version =
            protobuf::EnumOrUnknown::new(scip::types::ProtocolVersion::UnspecifiedProtocolVersion);
        metadata.project_root = String::from("file:///workspace");
        let mut info = scip::types::ToolInfo::new();
        info.name = String::from("rust-analyzer");
        info.version = String::from("2026-11-01");
        metadata.tool_info = protobuf::MessageField::some(info);
        index.metadata = protobuf::MessageField::some(metadata);
        for path in ["src/lib.rs", "src/store.rs"] {
            let mut document = scip::types::Document::new();
            document.relative_path = String::from(path);
            document.language = String::from("rust");
            index.documents.push(document);
        }
        let whole = index.write_to_bytes()?;
        assert_eq!(ScipIndex::decode(&whole)?.documents().len(), 2);
        let mut prefixes = 0;
        for cut in 1..whole.len() {
            match ScipIndex::decode(&whole[..cut]) {
                Err(ScipError::Decode { .. }) => {}
                Err(other) => panic!("cut at {cut} produced {other:?}"),
                Ok(partial) => {
                    prefixes += 1;
                    assert!(
                        partial.documents().len() < 2,
                        "cut at {cut} decoded as a complete index"
                    );
                }
            }
        }
        // Two document boundaries and a handful of field boundaries: a prefix
        // can only end where a field ends, and there are not many of those.
        assert!(prefixes < whole.len() / 4, "{prefixes} prefixes");
        Ok(())
    }

    #[test]
    fn a_cut_inside_a_field_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        // The common truncation: a length prefix that promises more bytes than
        // the file holds. The stream is pinned to the file, so this is a
        // `LimitIncrease` rather than a short read reported as success.
        let mut index = scip::types::Index::new();
        let mut metadata = scip::types::Metadata::new();
        metadata.project_root = String::from("file:///workspace");
        index.metadata = protobuf::MessageField::some(metadata);
        let whole = index.write_to_bytes()?;
        let error = ScipIndex::decode(&whole[..2]);
        assert!(
            matches!(&error, Err(ScipError::Decode { reason }) if reason.contains("limit")),
            "unexpected: {error:?}"
        );
        Ok(())
    }

    #[test]
    fn an_unknown_protocol_version_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        let mut index = scip::types::Index::new();
        let mut metadata = scip::types::Metadata::new();
        metadata.version = protobuf::EnumOrUnknown::from_i32(7);
        index.metadata = protobuf::MessageField::some(metadata);
        let bytes = index.write_to_bytes()?;
        let error = ScipIndex::decode(&bytes);
        assert!(
            matches!(error, Err(ScipError::UnsupportedVersion { found: 7 })),
            "unexpected: {error:?}"
        );
        Ok(())
    }

    #[test]
    fn a_missing_metadata_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        let mut index = scip::types::Index::new();
        let mut document = scip::types::Document::new();
        document.relative_path = String::from("src/lib.rs");
        document.language = String::from("rust");
        index.documents.push(document);
        let bytes = index.write_to_bytes()?;
        let error = ScipIndex::decode(&bytes);
        assert!(
            matches!(&error, Err(ScipError::Decode { reason }) if reason.contains("metadata")),
            "unexpected: {error:?}"
        );
        Ok(())
    }

    #[test]
    fn a_range_of_the_wrong_shape_is_refused() {
        let error = range_of(&[1, 2], None, "src/a.rs");
        assert!(
            matches!(&error, Err(ScipError::Range { detail, .. }) if detail.contains("three or four")),
            "unexpected: {error:?}"
        );
        let error = range_of(&[1, 2, 3, 4, 5], None, "src/a.rs");
        assert!(error.is_err());
        let error = range_of(&[-1, 0, 3], None, "src/a.rs");
        assert!(
            matches!(&error, Err(ScipError::Range { detail, .. }) if detail.contains("negative")),
            "unexpected: {error:?}"
        );
        let error = range_of(&[4, 0, 3, 0], None, "src/a.rs");
        assert!(
            matches!(&error, Err(ScipError::Range { detail, .. }) if detail.contains("before it starts")),
            "unexpected: {error:?}"
        );
        assert!(range_of(&[], None, "src/a.rs").is_err());
    }

    #[test]
    fn a_three_element_range_is_one_line() -> Result<(), ScipError> {
        let range = range_of(&[7, 4, 9], None, "src/a.rs")?;
        assert_eq!((range.start_line, range.start_col), (7, 4));
        assert_eq!((range.end_line, range.end_col), (7, 9));
        Ok(())
    }

    #[test]
    fn an_encoding_is_the_language_default_when_the_indexer_says_nothing() {
        assert_eq!(Encoding::resolve(0, "rust"), Ok(Encoding::Utf8));
        assert_eq!(Encoding::resolve(0, "cpp"), Ok(Encoding::Utf8));
        assert_eq!(Encoding::resolve(0, "python"), Ok(Encoding::Utf32));
        assert_eq!(Encoding::resolve(0, "typescript"), Ok(Encoding::Utf16));
        assert_eq!(Encoding::resolve(1, "python"), Ok(Encoding::Utf8));
        assert!(Encoding::resolve(0, "luau").is_err());
        assert!(Encoding::resolve(9, "rust").is_err());
    }

    #[test]
    fn a_column_is_converted_from_its_unit() {
        // `é` is one UTF-32 scalar, one UTF-16 unit and two UTF-8 bytes.
        let line = "é x";
        assert_eq!(Encoding::Utf8.column_to_byte(line, 3), Some(3));
        assert_eq!(Encoding::Utf16.column_to_byte(line, 2), Some(3));
        assert_eq!(Encoding::Utf32.column_to_byte(line, 2), Some(3));
        assert_eq!(Encoding::Utf8.column_to_byte(line, 1), None);
        assert_eq!(Encoding::Utf16.column_to_byte(line, 9), None);
        // A character outside the BMP is two UTF-16 units and one scalar.
        let wide = "𝄞 x";
        assert_eq!(Encoding::Utf16.column_to_byte(wide, 2), Some(4));
        assert_eq!(Encoding::Utf16.column_to_byte(wide, 1), None);
        assert_eq!(Encoding::Utf32.column_to_byte(wide, 1), Some(4));
    }

    #[test]
    fn roles_read_the_bitset() {
        let roles = Roles::from_bits(Roles::DEFINITION | Roles::WRITE);
        assert!(roles.definition());
        assert!(roles.writes());
        assert!(!roles.reads());
        assert_eq!(roles.occurrence_role(), OccurrenceRole::Definition);
        let forward = Roles::from_bits(Roles::DEFINITION | Roles::FORWARD);
        assert!(forward.forward());
        assert_eq!(forward.occurrence_role(), OccurrenceRole::Reference);
        assert_eq!(
            Roles::from_bits(Roles::READ).occurrence_role(),
            OccurrenceRole::Read
        );
        assert_eq!(
            Roles::from_bits(Roles::IMPORT).occurrence_role(),
            OccurrenceRole::Reference
        );
        assert_eq!(
            Roles::from_bits(Roles::TEST | Roles::DEFINITION).occurrence_role(),
            OccurrenceRole::Definition
        );
        assert_eq!(
            Roles::from_bits(0).occurrence_role(),
            OccurrenceRole::Reference
        );
    }

    #[test]
    fn an_index_is_read_from_a_file() -> Result<(), Box<dyn std::error::Error>> {
        let mut index = scip::types::Index::new();
        let mut metadata = scip::types::Metadata::new();
        metadata.project_root = String::from("file:///workspace");
        index.metadata = protobuf::MessageField::some(metadata);
        let mut document = scip::types::Document::new();
        document.relative_path = String::from("src/lib.rs");
        document.language = String::from("rust");
        index.documents.push(document);
        let directory = crate::replen_testkit::TempDir::new("scip-read")?;
        let path = directory.join("index.scip");
        std::fs::write(&path, index.write_to_bytes()?)?;
        let read = ScipIndex::read(&path)?;
        assert_eq!(read.documents().len(), 1);
        assert_eq!(read.project_root(), Some("file:///workspace"));
        // A path that is not there is a typed refusal naming it, not a panic.
        let error = ScipIndex::read(directory.join("absent.scip"));
        assert!(
            matches!(&error, Err(ScipError::Io { path, .. }) if path.ends_with("absent.scip")),
            "unexpected: {error:?}"
        );
        Ok(())
    }

    #[test]
    fn a_documented_kind_is_placed_or_left_unset() {
        assert_eq!(kind_of(17), Some(SymbolKind::Function));
        assert_eq!(kind_of(7), Some(SymbolKind::Class));
        assert_eq!(kind_of(11), Some(SymbolKind::Enum));
        assert_eq!(kind_of(26), Some(SymbolKind::Method));
        // `UnspecifiedKind` names no kind, and neither does a value from a
        // protocol this build does not know.
        assert_eq!(kind_of(0), None);
        assert_eq!(kind_of(99_999), None);
    }
}
