//! A derived artifact damaged on disk, and the rebuild that makes it a notice
//! rather than a fatal error.
//!
//! `ADR-0006` says the index is derived and disposable: losing it costs a
//! rebuild, not a fact. The review checklist for this item says the same thing
//! as an assertion - *a corrupt index is rebuilt, not fatal* - and this module is
//! where that assertion is made. It needs three things, and each is real:
//!
//! 1. a **source** the index is derived from, committed in the fixture
//!    (`corrupt-index/source.txt`);
//! 2. a **derived artifact** with a checksum over its body, so damage is
//!    detectable rather than trusted (`corrupt-index/index.bin`);
//! 3. a **derivation** that is deterministic, so a rebuild can be compared byte
//!    for byte with the artifact that was damaged.
//!
//! # Why the format is written here
//!
//! The production index is `replen-graph`'s SQLite database and its rebuild is
//! `Graph::rebuild`, tested in `crates/replen-graph/tests/rebuild.rs`. This module
//! does not pretend to be that database. What it is: the smallest artifact with
//! the property under test - a header that commits to a body, and a body that is
//! a pure function of a source - so the *recovery shape* is provable without a
//! dependency this crate does not have. The claim proved is exactly the
//! checklist's: a damaged derived artifact is a typed refusal, and re-deriving it
//! from source restores it byte for byte and makes it answer again.
//!
//! # Why the hash is `crate::replen_testkit::hash`
//!
//! The tree has one FNV-1a 64-bit implementation, already pinned by its own
//! published-vector test. A second one here would be a second thing to keep
//! right, and a fixture whose checksum is computed by a copy of the function
//! under test is a fixture that agrees with its own bug.

use std::error::Error;
use std::path::{Path, PathBuf};

use crate::replen_testkit::faults::{Expected, Fault, FaultError, Fixture};
use crate::replen_testkit::hash::fnv1a_64;

/// The artifact's first line, so a file that is not an index is refused by name.
pub const INDEX_HEADER: &str = "AIHIDX1";

/// The separator between a file path and the symbol it contributed.
pub const SYMBOL_SEPARATOR: char = ':';

/// One symbol a file contributed, as the artifact records it.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct Symbol {
    /// The project-relative file.
    pub file: String,
    /// The symbol's key.
    pub symbol: String,
}

/// Derive the artifact's body from a source listing.
///
/// The source is one `file symbol` pair per line. The body is those pairs sorted
/// and rendered one per line, so the derivation is a pure function of the source
/// and a rebuild is comparable byte for byte.
///
/// # Errors
///
/// Returns a message naming the line when a source line is not two fields.
pub fn derive_body(source: &str) -> Result<String, Box<dyn Error>> {
    let mut symbols = Vec::new();
    for (index, line) in source.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let (file, symbol) = line.split_once(char::is_whitespace).ok_or_else(|| {
            format!(
                "line {} of the source is not `file symbol`: {line:?}",
                index + 1
            )
        })?;
        symbols.push(Symbol {
            file: file.to_owned(),
            symbol: symbol.trim().to_owned(),
        });
    }
    symbols.sort();
    Ok(symbols.into_iter().fold(String::new(), |mut body, symbol| {
        body.push_str(&symbol.file);
        body.push(SYMBOL_SEPARATOR);
        body.push_str(&symbol.symbol);
        body.push('\n');
        body
    }))
}

/// Render a whole artifact: the header with the body's checksum, then the body.
#[must_use]
pub fn render(body: &str) -> String {
    format!("{INDEX_HEADER} {:016x}\n{body}", fnv1a_64(body.as_bytes()))
}

/// Write the artifact derived from `source_path` at `artifact_path`.
///
/// This is the rebuild. It reads the source, derives the body, and writes the
/// artifact whole.
///
/// # Errors
///
/// Returns the operating system's reason when either file cannot be read or
/// written, and the derivation's own refusal.
pub fn rebuild(source_path: &Path, artifact_path: &Path) -> Result<(), Box<dyn Error>> {
    let source = std::fs::read_to_string(source_path)?;
    let body = derive_body(&source)?;
    std::fs::write(artifact_path, render(&body))?;
    Ok(())
}

/// Why an artifact could not be opened.
#[derive(Debug)]
pub enum IndexError {
    /// The file could not be read.
    Io {
        /// The path that was read.
        path: PathBuf,
        /// The operating system's reason.
        source: std::io::Error,
    },
    /// The file does not start with the header.
    NotAnIndex {
        /// The path that was read.
        path: PathBuf,
    },
    /// The body is not the body the header committed to.
    Damaged {
        /// The path that was read.
        path: PathBuf,
        /// The checksum the header promised.
        recorded: u64,
        /// The checksum the body has.
        found: u64,
    },
}

impl std::fmt::Display for IndexError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io { path, source } => {
                write!(formatter, "cannot read {}: {source}", path.display())
            }
            Self::NotAnIndex { path } => {
                write!(formatter, "{} is not an index artifact", path.display())
            }
            Self::Damaged {
                path,
                recorded,
                found,
            } => write!(
                formatter,
                "{} is damaged: the header records {recorded:016x} and the body holds \
                 {found:016x}; rebuild it from source",
                path.display()
            ),
        }
    }
}

impl Error for IndexError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::NotAnIndex { .. } | Self::Damaged { .. } => None,
        }
    }
}

/// An opened artifact.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Index {
    /// The symbols it holds, in artifact order.
    pub symbols: Vec<Symbol>,
}

impl Index {
    /// Open the artifact at `path`, refusing a damaged one.
    ///
    /// # Errors
    ///
    /// Returns [`IndexError::Io`] when the file cannot be read,
    /// [`IndexError::NotAnIndex`] when it has no header, and
    /// [`IndexError::Damaged`] when the checksum disagrees. The last is the
    /// notice the caller turns into a rebuild; it is not a panic and not a
    /// silently truncated answer.
    pub fn open(path: &Path) -> Result<Self, IndexError> {
        let text = std::fs::read_to_string(path).map_err(|source| IndexError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        let (header, body) = text
            .split_once('\n')
            .ok_or_else(|| IndexError::NotAnIndex {
                path: path.to_path_buf(),
            })?;
        let recorded = header
            .strip_prefix(INDEX_HEADER)
            .map(str::trim)
            .and_then(|hex| u64::from_str_radix(hex, 16).ok())
            .ok_or_else(|| IndexError::NotAnIndex {
                path: path.to_path_buf(),
            })?;
        let found = fnv1a_64(body.as_bytes());
        if recorded != found {
            return Err(IndexError::Damaged {
                path: path.to_path_buf(),
                recorded,
                found,
            });
        }
        let mut symbols = Vec::new();
        for line in body.lines() {
            if line.is_empty() {
                continue;
            }
            let (file, symbol) =
                line.split_once(SYMBOL_SEPARATOR)
                    .ok_or_else(|| IndexError::Damaged {
                        path: path.to_path_buf(),
                        recorded,
                        found,
                    })?;
            symbols.push(Symbol {
                file: file.to_owned(),
                symbol: symbol.to_owned(),
            });
        }
        Ok(Self { symbols })
    }

    /// The symbols a file contributed, in artifact order.
    #[must_use]
    pub fn of_file(&self, file: &str) -> Vec<&str> {
        self.symbols
            .iter()
            .filter(|symbol| symbol.file == file)
            .map(|symbol| symbol.symbol.as_str())
            .collect()
    }
}

/// The corrupt-index fixture: the source, the artifact and the damage to make.
///
/// # Errors
///
/// Returns the fixture's own error, and refuses a fixture that names no artifact
/// or no damage, because a corruption with no offset is a corruption nobody can
/// reproduce.
pub fn fixture() -> Result<(Fixture, PathBuf, PathBuf, usize, u8), FaultError> {
    let fixture = Fixture::load(Fault::CorruptIndex)?;
    fixture.check(Fault::CorruptIndex)?;
    let artifact = fixture.file(fixture.artifact.as_ref())?;
    let source = fixture.file(Some(&String::from("source.txt")))?;
    let offset = fixture.damage_at.ok_or_else(|| FaultError::Malformed {
        path: crate::replen_testkit::faults::fixture_root().join(Fault::CorruptIndex.label()),
        message: String::from("corrupt-index must name the offset it damages"),
    })?;
    let byte = fixture.damage_byte.ok_or_else(|| FaultError::Malformed {
        path: crate::replen_testkit::faults::fixture_root().join(Fault::CorruptIndex.label()),
        message: String::from("corrupt-index must name the byte it writes"),
    })?;
    Ok((fixture, source, artifact, offset, byte))
}

/// The outcome the recovery path owes: a typed notice, then a rebuild.
#[must_use]
pub const fn expected() -> Expected {
    Expected::Notice
}

#[cfg(test)]
mod tests {
    use super::{Index, IndexError, derive_body, expected, fixture, rebuild, render};
    use crate::replen_testkit::TempDir;
    use crate::replen_testkit::faults::Expected;
    use crate::replen_testkit::faults_disk::Corrupt;
    use std::error::Error;

    type Fallible = Result<(), Box<dyn Error>>;

    #[test]
    fn the_committed_artifact_is_the_derivation_of_its_source() -> Fallible {
        let (_fixture, source, artifact, _offset, _byte) = fixture()?;
        let text = std::fs::read_to_string(&source)?;
        let body = derive_body(&text)?;
        let committed = std::fs::read_to_string(&artifact)?;
        assert_eq!(
            committed,
            render(&body),
            "the committed artifact must be the source's derivation, or the fixture \
             is not derived from anything"
        );
        Ok(())
    }

    #[test]
    fn a_damaged_index_is_a_typed_notice_and_a_rebuild_restores_it() -> Fallible {
        let (fixture, source, artifact, offset, byte) = fixture()?;
        assert_eq!(fixture.expected, Expected::Notice);
        assert_eq!(expected(), Expected::Notice);

        let directory = TempDir::new("fault-index")?;
        let copy = directory.join("index.bin");
        std::fs::copy(&artifact, &copy)?;

        // The control: the undamaged artifact opens and answers, so the refusal
        // below is the damage's and not a reader that refuses everything.
        let before = Index::open(&copy)?;
        assert_eq!(before.of_file("src/a.rs"), vec!["a", "b"]);
        assert_eq!(before.symbols.len(), 4);

        // The fault: one byte flipped in the body.
        let damage = Corrupt::at(&copy, offset, byte)?;
        assert!(damage.verify()?);

        // The typed outcome: a notice naming both checksums, not a truncated
        // index and not a panic.
        let error = Index::open(&copy).err();
        let recovery = match error {
            Some(IndexError::Damaged {
                recorded, found, ..
            }) => {
                assert_ne!(recorded, found, "the checksums must disagree");
                format!("{recorded:016x} != {found:016x}")
            }
            other => return Err(format!("expected a damage notice, got {other:?}").into()),
        };
        assert!(
            recovery.contains("!="),
            "the notice names both checksums: {recovery}"
        );

        // The recovery: rebuild from source, and the artifact is the committed
        // one again, byte for byte, and answers the same query. "Rebuilt, not
        // fatal" is exactly this pair of assertions.
        rebuild(&source, &copy)?;
        assert_eq!(
            std::fs::read(&copy)?,
            std::fs::read(&artifact)?,
            "the rebuild must reproduce the committed artifact exactly"
        );
        let after = Index::open(&copy)?;
        assert_eq!(after, before);
        assert_eq!(after.of_file("src/a.rs"), vec!["a", "b"]);
        Ok(())
    }

    #[test]
    fn a_file_that_is_not_an_index_is_refused_by_name() -> Fallible {
        let directory = TempDir::new("fault-index-not")?;
        let path = directory.join("other.bin");
        std::fs::write(&path, b"nonsense\nmore\n")?;
        let error = Index::open(&path).err();
        assert!(
            matches!(error, Some(IndexError::NotAnIndex { .. })),
            "a file with no header is not an index, got {error:?}"
        );
        Ok(())
    }

    #[test]
    fn a_source_line_that_is_not_a_pair_is_refused() -> Fallible {
        let error = derive_body("src/a.rs a\nonlyonefield\n")
            .err()
            .map(|error| error.to_string());
        let message = error.ok_or("a source line that is not `file symbol` must be refused")?;
        assert!(
            message.contains("line 2"),
            "the refusal names the line it could not read: {message}"
        );
        assert!(
            message.contains("file symbol"),
            "the refusal names the shape it wanted: {message}"
        );
        assert!(
            message.contains("onlyonefield"),
            "the refusal quotes the line it refused: {message}"
        );
        // The control: a well-formed source derives.
        assert_eq!(
            derive_body("src/a.rs a\n").ok().as_deref(),
            Some("src/a.rs:a\n")
        );
        Ok(())
    }
}
