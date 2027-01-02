//! A note: its vault-relative path, its bytes, and the document those bytes
//! parse to.
//!
//! # Identity
//!
//! A note is identified by its path inside the vault, with `/` separators and
//! the `.md` extension: `public/guide/intro.md`. That is the identity the graph
//! stores (`notes.path`, and `NodeRef::Note`), the identity a wikilink resolves
//! to, and the identity a diff shows. It is *not* derived from the note's
//! title, because a title is prose and prose changes; a path changes when
//! someone moves the file, and that is a fact worth seeing in a diff.
//!
//! A path is validated on the way in, so a `NotePath` that exists cannot leave
//! the vault: no absolute path, no `..`, no backslash (a separator on another
//! platform, a legal filename character here, so accepting one would mean two
//! spellings of one note), and it must end in `.md`.
//!
//! # Reading never writes
//!
//! [`Note::parse`] takes a string and returns a value. It does not open a file.
//! [`Note::render`] gives back exactly the bytes it was given.
//! [`Note::render_normalized`] is the deterministic form used when a caller
//! wants a canonical note, [`Note::write_normalized`] writes that form, and
//! [`Note::write_raw`] writes [`Note::source`] unchanged. The two writers are
//! deliberate: a section edit computes exact bytes and must not go through the
//! normaliser, which sorts frontmatter keys and strips trailing whitespace.
//! `DiskStore` writes the bytes the tool computed through a temp file and a
//! rename; `write_normalized` is for creating or rewriting a note. There is no
//! third path by which a read could touch the file it read: no cache, no
//! sidecar, no status.

use core::fmt;
use std::path::Path;

use crate::replen_vault::error::{NoteDefect, PathDefect, VaultError};
use crate::replen_vault::parse::Document;

/// A note's path, relative to the vault root.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NotePath(String);

impl NotePath {
    /// Validate a vault-relative path.
    ///
    /// # Errors
    ///
    /// Returns [`PathDefect`] when the string is empty, absolute, uses a
    /// backslash, does not end in `.md`, has an empty component, or has a `.`
    /// or `..` component.
    pub fn parse(path: &str) -> Result<Self, PathDefect> {
        if path.is_empty() {
            return Err(PathDefect::Empty);
        }
        if path.starts_with('/') {
            return Err(PathDefect::Absolute);
        }
        if path.contains('\\') {
            return Err(PathDefect::Backslash);
        }

        for component in path.split('/') {
            match component {
                "" => return Err(PathDefect::EmptyComponent),
                "." => return Err(PathDefect::Current),
                ".." => return Err(PathDefect::Parent),
                _ => {}
            }
        }

        let Some(name) = path.rsplit('/').next() else {
            return Err(PathDefect::Empty);
        };
        if name.rsplit_once('.').map(|(_, extension)| extension) != Some("md")
            || name.len() <= ".md".len()
        {
            return Err(PathDefect::NotMarkdown);
        }

        Ok(Self(path.to_owned()))
    }

    /// The path as it is written.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The note's name without its folder or extension: the word a wikilink
    /// spells.
    #[must_use]
    pub fn title(&self) -> &str {
        let name = self.0.rsplit('/').next().unwrap_or(&self.0);
        name.strip_suffix(".md").unwrap_or(name)
    }

    /// The path without its `.md`, which is what a wikilink to a note in a
    /// folder spells.
    #[must_use]
    pub fn stem(&self) -> &str {
        self.0.strip_suffix(".md").unwrap_or(&self.0)
    }

    /// The first folder of the path, when there is one.
    #[must_use]
    pub fn folder(&self) -> Option<&str> {
        match self.0.split_once('/') {
            Some((folder, _)) => Some(folder),
            None => None,
        }
    }
}

impl fmt::Display for NotePath {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// A note: where it is, what it says, and what that parses to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    path: NotePath,
    source: String,
    document: Document,
}

impl Note {
    /// Parse a note's bytes.
    ///
    /// # Errors
    ///
    /// Returns [`NoteDefect`] when the bytes are not a note the parser can
    /// read. The defect names the line and what was expected there.
    pub fn parse(path: NotePath, source: String) -> Result<Self, NoteDefect> {
        let document = Document::parse(&source)?;
        Ok(Self {
            path,
            source,
            document,
        })
    }

    /// The note's path.
    #[must_use]
    pub const fn path(&self) -> &NotePath {
        &self.path
    }

    /// The bytes the note was parsed from.
    #[must_use]
    pub fn source(&self) -> &str {
        &self.source
    }

    /// The parsed document.
    #[must_use]
    pub const fn document(&self) -> &Document {
        &self.document
    }

    /// The note exactly as it was read.
    ///
    /// Equal to [`Note::source`] by construction, and asserted against it in
    /// the round-trip tests, which compare bytes rather than structures: a
    /// comparison of parsed values would hide exactly the damage that matters.
    #[must_use]
    pub fn render(&self) -> String {
        self.document.render()
    }

    /// The note in the deterministic form the tool writes.
    #[must_use]
    pub fn render_normalized(&self) -> String {
        self.document.render_normalized()
    }

    /// Write the note in its normalised form.
    ///
    /// Nothing calls it on a read path. A caller that wants to preserve a note
    /// byte for byte writes [`Note::write_raw`] or hands the bytes to
    /// [`crate::replen_vault::store::DiskStore`]; a caller that is creating or rewriting a
    /// note uses this, so two runs that produce the same note produce the same
    /// file.
    ///
    /// # Errors
    ///
    /// Returns [`VaultError::Read`] when the file cannot be written. The
    /// variant is shared with reading because the code is the same
    /// (`schema.invalid`) and the message already names the path and the
    /// operating system's reason.
    pub fn write_normalized(&self, path: &Path) -> Result<(), VaultError> {
        std::fs::write(path, self.render_normalized()).map_err(|source| VaultError::Read {
            path: path.to_path_buf(),
            source,
        })
    }

    /// Write the bytes the note was parsed from, exactly.
    ///
    /// This is the second writer, named deliberately: a caller that has already
    /// computed the bytes of an edit - [`crate::replen_vault::tools::Tools::section_update`]
    /// does - must be able to put them on disk without the normaliser touching
    /// them. The store's compare-and-write is the atomic path; this is the
    /// direct one, and `tests/no_write_back.rs` lists it by name rather than
    /// letting a write path appear unannounced.
    ///
    /// # Errors
    ///
    /// Returns [`VaultError::Read`] when the file cannot be written, for the
    /// same reason [`Note::write_normalized`] does.
    pub fn write_raw(&self, path: &Path) -> Result<(), VaultError> {
        std::fs::write(path, &self.source).map_err(|source| VaultError::Read {
            path: path.to_path_buf(),
            source,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_names_its_title_stem_and_folder() -> Result<(), PathDefect> {
        let path = NotePath::parse("public/guide/intro.md")?;
        assert_eq!(path.title(), "intro");
        assert_eq!(path.stem(), "public/guide/intro");
        assert_eq!(path.folder(), Some("public"));
        Ok(())
    }

    #[test]
    fn a_note_at_the_vault_root_has_no_folder() -> Result<(), PathDefect> {
        let path = NotePath::parse("intro.md")?;
        assert_eq!(path.folder(), None);
        assert_eq!(path.title(), "intro");
        Ok(())
    }

    #[test]
    fn every_path_defect_is_refused() {
        for (path, expected) in [
            ("", PathDefect::Empty),
            ("/etc/passwd.md", PathDefect::Absolute),
            ("public\\a.md", PathDefect::Backslash),
            ("public/notes.txt", PathDefect::NotMarkdown),
            ("public//a.md", PathDefect::EmptyComponent),
            ("./a.md", PathDefect::Current),
            ("public/../a.md", PathDefect::Parent),
            (".md", PathDefect::NotMarkdown),
        ] {
            assert_eq!(NotePath::parse(path), Err(expected), "for {path:?}");
        }
    }

    #[test]
    fn a_note_renders_its_own_bytes() -> Result<(), Box<dyn std::error::Error>> {
        let source = String::from("---\ntitle: A\n---\nbody  \n");
        let note = Note::parse(NotePath::parse("public/a.md")?, source.clone())?;
        assert_eq!(note.render(), source);
        assert_ne!(note.render_normalized(), source);
        assert_eq!(note.render_normalized(), "---\ntitle: A\n---\nbody\n");
        Ok(())
    }

    #[test]
    fn write_raw_writes_the_source_byte_for_byte() -> Result<(), Box<dyn std::error::Error>> {
        // The order of the keys, the trailing spaces and the missing final
        // newline are all things `render_normalized` changes, so a file that
        // comes back changed proves the raw writer took the normaliser.
        let source = String::from("---\nz: 1\na: 2\n---\nbody  \r\nlast");
        let note = Note::parse(NotePath::parse("public/a.md")?, source.clone())?;
        let fixture = crate::replen_testkit::TempDir::new("note-write-raw")?;
        let path = fixture.join("a.md");

        note.write_raw(&path)?;
        assert_eq!(
            std::fs::read_to_string(&path)?,
            source,
            "write_raw did not write the source it holds"
        );

        note.write_normalized(&path)?;
        assert_ne!(
            std::fs::read_to_string(&path)?,
            source,
            "write_normalized was expected to change this note, so the two writers differ"
        );
        Ok(())
    }
}
