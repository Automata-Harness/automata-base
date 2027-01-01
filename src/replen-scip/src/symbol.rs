//! The SCIP symbol string: what it names, and what a human calls it.
//!
//! # Why the string is parsed at all
//!
//! A SCIP symbol is the one identity in this system that names a single
//! definition in the universe: `rust-analyzer cargo replen-graph 0.1.0 Store#open().`
//! is one method and no other. The graph stores it verbatim in `symbols.scip_id`
//! and never rewrites it, because a rewritten identity is a different identity.
//! What the adapter needs from it is narrower: a display name for
//! `symbols.human_key`, and a descriptor path to fall back on when the
//! approximate tier did not see the definition.
//!
//! # Why it is not hand-parsed here
//!
//! The descriptor grammar has escapes (`` `a b` ``, `a b`), six suffix kinds,
//! disambiguators for overloads and a package triple that may be `.` for
//! absent. `scip` ships the parser the format is specified with, so this module
//! converts its output rather than reimplementing the grammar; a second parser
//! would be a second answer to what a symbol string means.
//!
//! # The fallback path is not the identity
//!
//! [`ScipSymbol::qualified`] joins the descriptor names with a separator, which
//! gives `Store::open` for the symbol above. That is what the approximate tier
//! spells for the same method, so the two agree when the definition sits in a
//! file whose module path is empty. It is *not* always equal: a descriptor
//! chain carries the module path from the crate root, and the approximate tier
//! only carries containers inside one file. The importer therefore prefers the
//! approximate tier's key whenever it can match a definition to one, and uses
//! this string only for a definition the approximate tier never saw. See
//! [`crate::replen_scip::Importer`].

use core::fmt;

use crate::replen_scip::error::ScipError;

/// A SCIP package: who published it, what it is called, and which version.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Package {
    /// The package manager (`cargo`, `npm`, `pypi`, or empty).
    pub manager: String,
    /// The package name.
    pub name: String,
    /// The package version, or empty when the indexer did not know one.
    pub version: String,
}

/// What a descriptor introduces, which decides how a symbol string is read.
///
/// The suffix is a *shape*, not a kind: `Method` covers a Rust method and a
/// Python function because both are terms with a parameter list. What a symbol
/// is for the graph comes from `SymbolInformation.kind`, when the indexer sent
/// one, and from [`Suffix::symbol_kind`] otherwise.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Suffix {
    /// A namespace or module (`foo/`).
    Namespace,
    /// A type, trait, class or struct (`Store#`).
    Type,
    /// A term: a value, a field, a constant (`NAME.`).
    Term,
    /// A callable (`open().`).
    Method,
    /// A generic parameter (`T[]`).
    TypeParameter,
    /// A function parameter (`x:`).
    Parameter,
    /// A macro (`println!`).
    Macro,
    /// A member of an enumeration.
    Meta,
    /// A definition local to one document (`local 12`).
    Local,
    /// A descriptor whose suffix this build does not know.
    Unspecified,
}

impl Suffix {
    /// The suffix `scip` reported, as this crate's vocabulary.
    const fn from_scip(suffix: scip::types::descriptor::Suffix) -> Self {
        match suffix {
            scip::types::descriptor::Suffix::Namespace => Self::Namespace,
            scip::types::descriptor::Suffix::Type => Self::Type,
            scip::types::descriptor::Suffix::Term => Self::Term,
            scip::types::descriptor::Suffix::Method => Self::Method,
            scip::types::descriptor::Suffix::TypeParameter => Self::TypeParameter,
            scip::types::descriptor::Suffix::Parameter => Self::Parameter,
            scip::types::descriptor::Suffix::Macro => Self::Macro,
            scip::types::descriptor::Suffix::Meta => Self::Meta,
            scip::types::descriptor::Suffix::Local => Self::Local,
            _ => Self::Unspecified,
        }
    }

    /// The graph kind this shape implies, when it implies one.
    ///
    /// A namespace is a module, a type is a type, a callable is a function and
    /// a term is a constant or a variable that the shape alone cannot tell
    /// apart - so a term answers `None` and the caller keeps whatever the
    /// approximate tier said. Guessing `Constant` for every term would relabel
    /// every local binding.
    #[must_use]
    pub const fn symbol_kind(self) -> Option<crate::replen_graph::SymbolKind> {
        match self {
            Self::Namespace => Some(crate::replen_graph::SymbolKind::Module),
            Self::Type => Some(crate::replen_graph::SymbolKind::Type),
            Self::Method => Some(crate::replen_graph::SymbolKind::Function),
            Self::Macro => Some(crate::replen_graph::SymbolKind::Macro),
            Self::Term
            | Self::TypeParameter
            | Self::Parameter
            | Self::Meta
            | Self::Local
            | Self::Unspecified => None,
        }
    }
}

/// One step in a SCIP symbol's descriptor chain.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Descriptor {
    /// The name, with the format's escapes already resolved.
    pub name: String,
    /// What kind of step this is.
    pub suffix: Suffix,
    /// The disambiguator that tells two overloads apart, or empty.
    ///
    /// Kept because it is what distinguishes `new(+1).` from `new(+2).`, and
    /// the overload report is unreadable without it. It is *not* part of the
    /// display name and not part of the fallback qualified name: the
    /// approximate tier cannot spell it.
    pub disambiguator: String,
}

/// A parsed SCIP symbol string.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ScipSymbol {
    scheme: String,
    package: Option<Package>,
    descriptors: Vec<Descriptor>,
}

impl ScipSymbol {
    /// Parse a symbol string.
    ///
    /// # Errors
    ///
    /// Returns [`ScipError::Symbol`] when the string does not follow the
    /// `Descriptor` grammar. The string is carried back verbatim, because a
    /// caller reading the error has the index and wants to find the row.
    pub fn parse(text: &str) -> Result<Self, ScipError> {
        let parsed = scip::symbol::parse_symbol(text).map_err(|error| ScipError::Symbol {
            symbol: text.to_owned(),
            reason: format!("{error:?}"),
        })?;
        let package = parsed.package.as_ref().map(|package| Package {
            manager: package.manager.clone(),
            name: package.name.clone(),
            version: package.version.clone(),
        });
        let descriptors = parsed
            .descriptors
            .iter()
            .map(|descriptor| Descriptor {
                name: descriptor.name.clone(),
                suffix: descriptor
                    .suffix
                    .enum_value()
                    .map_or(Suffix::Unspecified, Suffix::from_scip),
                disambiguator: descriptor.disambiguator.clone(),
            })
            .collect();
        Ok(Self {
            scheme: parsed.scheme,
            package,
            descriptors,
        })
    }

    /// The scheme the indexer wrote: `rust-analyzer`, `scip-clang`, `local`.
    #[must_use]
    pub fn scheme(&self) -> &str {
        &self.scheme
    }

    /// The package the symbol belongs to, when it belongs to one.
    #[must_use]
    pub const fn package(&self) -> Option<&Package> {
        self.package.as_ref()
    }

    /// The descriptor chain, outermost first.
    #[must_use]
    pub fn descriptors(&self) -> &[Descriptor] {
        &self.descriptors
    }

    /// Whether this symbol names a definition inside one document.
    ///
    /// A local symbol is not an identity the graph may store: `local 12` means
    /// the twelfth local of whichever file it appears in, so two files' `local
    /// 12` are different definitions and neither can be looked up from the
    /// other. `replen-graph` refuses one as evidence for the same reason.
    #[must_use]
    pub fn is_local(&self) -> bool {
        self.scheme == "local"
    }

    /// The last descriptor's name: what a human calls this symbol.
    ///
    /// Falls back to the whole string for a symbol with no descriptors, which
    /// is a symbol string an indexer should not produce - but a display name
    /// that is empty would put an empty row in the full-text index, and the
    /// verbatim string is at least findable.
    #[must_use]
    pub fn name(&self) -> String {
        self.descriptors
            .last()
            .map_or_else(|| self.scheme.clone(), |last| last.name.clone())
    }

    /// The descriptor names joined by `separator`, skipping local descriptors.
    ///
    /// This is the shape the approximate tier spells for a nested symbol, and
    /// the importer's fallback key when no approximate symbol matches. See this
    /// module's header for why it is a fallback and not the identity.
    #[must_use]
    pub fn qualified(&self, separator: &str) -> String {
        let parts: Vec<&str> = self
            .descriptors
            .iter()
            .filter(|descriptor| descriptor.suffix != Suffix::Local)
            .map(|descriptor| descriptor.name.as_str())
            .collect();
        parts.join(separator)
    }

    /// Whether two definitions differ only by their disambiguator.
    ///
    /// Two overloads of one name in one file: what the approximate tier
    /// collapses and what the graph cannot store twice.
    #[must_use]
    pub fn overload_of(&self, other: &Self) -> bool {
        self.descriptors.len() == other.descriptors.len()
            && self
                .descriptors
                .iter()
                .zip(&other.descriptors)
                .all(|(left, right)| left.name == right.name && left.suffix == right.suffix)
            && self
                .descriptors
                .last()
                .zip(other.descriptors.last())
                .is_some_and(|(left, right)| left.disambiguator != right.disambiguator)
    }
}

impl fmt::Display for ScipSymbol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.scheme)?;
        if let Some(package) = &self.package {
            write!(
                f,
                " {}/{}/{}",
                package.manager, package.name, package.version
            )?;
        }
        for descriptor in &self.descriptors {
            write!(f, " {}", descriptor.name)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const METHOD: &str = "rust-analyzer cargo replen-graph 0.1.0 Store#open().";

    #[test]
    fn a_symbol_is_read_into_its_parts() -> Result<(), ScipError> {
        let symbol = ScipSymbol::parse(METHOD)?;
        assert_eq!(symbol.scheme(), "rust-analyzer");
        assert!(!symbol.is_local());
        assert_eq!(symbol.name(), "open");
        assert_eq!(symbol.qualified("::"), "Store::open");
        assert_eq!(symbol.qualified("."), "Store.open");
        let package = symbol.package().ok_or_else(|| ScipError::Symbol {
            symbol: METHOD.to_owned(),
            reason: String::from("no package"),
        })?;
        assert_eq!(package.manager, "cargo");
        assert_eq!(package.name, "replen-graph");
        assert_eq!(package.version, "0.1.0");
        Ok(())
    }

    #[test]
    fn a_local_symbol_is_not_an_identity() -> Result<(), ScipError> {
        let symbol = ScipSymbol::parse("local 12")?;
        assert!(symbol.is_local());
        assert_eq!(symbol.name(), "12");
        assert_eq!(symbol.qualified("::"), "");
        assert!(symbol.package().is_none());
        Ok(())
    }

    #[test]
    fn a_malformed_symbol_is_a_typed_refusal() {
        let error = ScipSymbol::parse("not a symbol at all");
        assert!(
            matches!(&error, Err(ScipError::Symbol { symbol, .. }) if symbol == "not a symbol at all"),
            "unexpected: {error:?}"
        );
        assert!(ScipSymbol::parse("").is_err());
    }

    #[test]
    fn two_overloads_are_recognised_as_such() -> Result<(), ScipError> {
        let first = ScipSymbol::parse("scip-clang cxx . . f(+1).")?;
        let second = ScipSymbol::parse("scip-clang cxx . . f(+2).")?;
        let other = ScipSymbol::parse("scip-clang cxx . . g().")?;
        assert!(first.overload_of(&second));
        assert!(!first.overload_of(&other));
        assert_eq!(first.qualified("::"), second.qualified("::"));
        assert_ne!(first.descriptors()[0].disambiguator, "");
        Ok(())
    }

    #[test]
    fn a_shape_implies_a_kind_only_when_it_can() {
        assert_eq!(
            Suffix::Type.symbol_kind(),
            Some(crate::replen_graph::SymbolKind::Type)
        );
        assert_eq!(Suffix::Term.symbol_kind(), None);
        assert_eq!(
            Suffix::Method.symbol_kind(),
            Some(crate::replen_graph::SymbolKind::Function)
        );
    }
}
