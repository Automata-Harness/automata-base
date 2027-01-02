//! A raw reference: a name a file wrote, and the confidence its producer allowed
//! it to claim.
//!
//! The approximate tier hands over a string and a site. It does not hand over a
//! meaning, and this type is where that distinction is kept: a [`Reference`] is
//! not an edge, it is the question an edge would answer.
//!
//! # The ceiling
//!
//! A producer that already knows its reference is weak - the extractor reports
//! every call site it saw without resolving any of them - can say so, and
//! [`Reference::capped`] is how. The resolver's answer is then the meet of that
//! ceiling and what its own rule supports, so a reference that arrives capped at
//! `heuristic` is never reported as `resolved`. The default ceiling is
//! [`CEILING`], the strongest an approximate
//! producer may claim, which is `resolved`: an uncapped reference asks the
//! resolver for its best honest answer.

use crate::replen_graph::{ApproximateConfidence, EdgeKind, Site, SymbolRef};

use crate::replen_resolve::confidence::CEILING;
use crate::replen_resolve::definition::simple_name;
use crate::replen_resolve::error::ResolveError;

/// One name written in one file, before anything resolved it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reference {
    src: SymbolRef,
    name: String,
    simple: String,
    kind: EdgeKind,
    file: String,
    line: u32,
    ceiling: ApproximateConfidence,
}

impl Reference {
    /// A reference to `name`, written in `file` at `line`, inside `src`.
    ///
    /// # Errors
    ///
    /// Returns [`ResolveError::Empty`] when the name, its last segment or the
    /// file is empty. A name whose last segment is empty (`Store::`) names
    /// nothing, so resolving it would be searching for a symbol no file can
    /// declare.
    pub fn new(
        src: SymbolRef,
        name: impl Into<String>,
        kind: EdgeKind,
        file: impl Into<String>,
        line: u32,
    ) -> Result<Self, ResolveError> {
        let name = name.into();
        let file = file.into();
        for (field, value) in [
            ("reference name", name.as_str()),
            ("file path", file.as_str()),
        ] {
            if value.trim().is_empty() {
                return Err(ResolveError::Empty { field });
            }
        }
        let simple = simple_name(&name).to_owned();
        if simple.is_empty() {
            return Err(ResolveError::Empty {
                field: "reference name's last segment",
            });
        }
        Ok(Self {
            src,
            name,
            simple,
            kind,
            file,
            line,
            ceiling: CEILING,
        })
    }

    /// Lower the strongest claim this reference may end up with.
    ///
    /// A ceiling above [`CEILING`] is not accepted: `exact` is a compiler's
    /// answer and no reference handed to a resolver can carry it. The cap only
    /// ever moves down, so a second call cannot raise a ceiling either.
    #[must_use]
    pub const fn capped(mut self, ceiling: ApproximateConfidence) -> Self {
        self.ceiling = crate::replen_resolve::confidence::meet(self.ceiling, ceiling);
        self
    }

    /// The symbol the reference is written inside.
    #[must_use]
    pub const fn src(&self) -> &SymbolRef {
        &self.src
    }

    /// The name as the file wrote it, which may be a path: `Counter::new`, `a.b`.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The last segment of [`Reference::name`], which is what a definition's
    /// simple name is compared against.
    #[must_use]
    pub fn simple(&self) -> &str {
        &self.simple
    }

    /// What the reference does with the name.
    #[must_use]
    pub const fn kind(&self) -> EdgeKind {
        self.kind
    }

    /// The project-relative path of the file it was written in.
    #[must_use]
    pub fn file(&self) -> &str {
        &self.file
    }

    /// The zero-based line it was written on.
    #[must_use]
    pub const fn line(&self) -> u32 {
        self.line
    }

    /// Where it was written, as an edge stores it.
    #[must_use]
    pub fn site(&self) -> Site {
        Site {
            file: self.file.clone(),
            line: self.line,
        }
    }

    /// The strongest confidence this reference may be resolved at.
    #[must_use]
    pub const fn ceiling(&self) -> ApproximateConfidence {
        self.ceiling
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_graph::ProjectKey;

    #[test]
    fn a_reference_that_names_nothing_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        let project = ProjectKey::parse("core")?;
        let src = SymbolRef::new(&project, "src/a.rs#run")?;
        assert_eq!(
            Reference::new(src.clone(), "", EdgeKind::Calls, "src/a.rs", 1),
            Err(ResolveError::Empty {
                field: "reference name"
            })
        );
        assert_eq!(
            Reference::new(src.clone(), "Store::", EdgeKind::Calls, "src/a.rs", 1),
            Err(ResolveError::Empty {
                field: "reference name's last segment"
            })
        );
        assert!(Reference::new(src, "open", EdgeKind::Calls, " ", 1).is_err());
        Ok(())
    }

    #[test]
    fn a_ceiling_only_moves_down() -> Result<(), Box<dyn std::error::Error>> {
        let project = ProjectKey::parse("core")?;
        let src = SymbolRef::new(&project, "src/a.rs#run")?;
        let reference = Reference::new(src, "open", EdgeKind::Calls, "src/a.rs", 1)?;
        assert_eq!(reference.ceiling(), CEILING);
        let lowered = reference.capped(ApproximateConfidence::Heuristic);
        assert_eq!(lowered.ceiling(), ApproximateConfidence::Heuristic);
        // Asking for `resolved` again does not undo the cap.
        assert_eq!(
            lowered.capped(ApproximateConfidence::Resolved).ceiling(),
            ApproximateConfidence::Heuristic
        );
        Ok(())
    }
}
