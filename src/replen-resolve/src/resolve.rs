//! The resolver: which scopes a name is looked up in, and what comes back.
//!
//! # The ladder
//!
//! A reference is looked up in four scopes, nearest first: the file it is
//! written in, its module, its project, and the projects its project declares a
//! dependency on. The first scope that holds the name decides, and the search
//! does not fall through past it - a name that is ambiguous in a file is
//! ambiguous, even when one file further out would have made it unique.
//!
//! # The rule, and what it buys
//!
//! Within the deciding scope, the import graph narrows the candidates: a
//! definition whose file the referencing file imports is confirmed. One
//! confirmed candidate resolves; several stay ambiguous; none means the name
//! matched without anything to confirm it, which is a heuristic at best.
//!
//! - `resolved` - one candidate, and a deterministic rule named it: the same
//!   file (no language writes an import of itself), the import graph, or a
//!   declared dependency.
//! - `heuristic` - one candidate by name in the same module or project, with no
//!   import to confirm it.
//! - `unresolved` - no candidate, or a reference its producer capped at
//!   `unresolved`.
//! - ambiguous - more than one candidate, reported as
//!   [`Resolution::Ambiguous`] with the list, and no edge at all. Picking one
//!   would be the failure this crate exists to prevent.
//!
//! The first two are combined with the producer's ceiling
//! ([`Reference::capped`]), so the answer is never stronger than what arrived:
//! see [`confidence`](crate::replen_resolve::confidence).
//!
//! # Cross-project
//!
//! The fourth scope is not a name search across the workspace. It is a walk of
//! the projects this one *declares* a dependency on (ADR-0007), and the
//! declaration is the evidence: a reference into a declared dependency is
//! `resolved` without an import, because the manifest said the two projects are
//! related and the import graph inside one project cannot see across the
//! boundary. A name that matches in a project nothing declares is not a
//! candidate, so it cannot even make a nearer name ambiguous.

use core::fmt;

use crate::replen_graph::{
    ApproximateConfidence, Edge, EdgeSource, ProjectKey, Provenance, Site, SymbolRef,
};

use crate::replen_resolve::confidence::{meet, rank};
use crate::replen_resolve::context::{Declared, Imports};
use crate::replen_resolve::definition::{Definition, Table};
use crate::replen_resolve::reference::Reference;

/// How near a definition was to the reference that named it.
///
/// Ordered nearest first, which is the order the resolver tries them in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Scope {
    /// The same file. The strongest scope, because a name declared once in a
    /// file and used in that file is not a guess about which file was meant.
    SameFile,
    /// The same module: the same directory, since a module is not recoverable
    /// from a path alone. A Rust `mod`, a Python package and a TypeScript
    /// directory are three different things and none of them is written in the
    /// path, so the directory is the coarsest unit that is still a scope and
    /// still a fact.
    SameModule,
    /// The same project - the crate or the package, as the registry declared it.
    SameProject,
    /// A project this one declares a dependency on. Farthest, and the only
    /// scope that may cross a project boundary at all.
    Declared,
}

impl fmt::Display for Scope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::SameFile => "same file",
            Self::SameModule => "same module",
            Self::SameProject => "same project",
            Self::Declared => "declared dependency",
        })
    }
}

/// What resolving one reference produced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Resolution {
    /// One candidate, at the confidence the rules allow.
    Resolved {
        /// The definition the name refers to.
        target: SymbolRef,
        /// The scope that found it.
        scope: Scope,
        /// `resolved` or `heuristic`; never `exact`.
        confidence: ApproximateConfidence,
    },
    /// More than one candidate in the deciding scope, so none was chosen.
    Ambiguous {
        /// The name as written.
        name: String,
        /// The scope the candidates came from.
        scope: Scope,
        /// Every candidate, in `(project, key)` order.
        candidates: Vec<SymbolRef>,
    },
    /// No candidate in any scope, or a reference its producer capped at
    /// `unresolved`.
    Unresolved {
        /// The name as written.
        name: String,
    },
}

impl Resolution {
    /// The confidence this resolution carries; `unresolved` unless it resolved.
    ///
    /// An ambiguity is not a weak edge, it is the absence of one, so it answers
    /// `unresolved` here. The candidates are in [`Resolution::candidates`].
    #[must_use]
    pub const fn confidence(&self) -> ApproximateConfidence {
        match self {
            Self::Resolved { confidence, .. } => *confidence,
            Self::Ambiguous { .. } | Self::Unresolved { .. } => ApproximateConfidence::Unresolved,
        }
    }

    /// The definition the name resolved to, when it resolved.
    #[must_use]
    pub const fn target(&self) -> Option<&SymbolRef> {
        match self {
            Self::Resolved { target, .. } => Some(target),
            Self::Ambiguous { .. } | Self::Unresolved { .. } => None,
        }
    }

    /// The scope that decided, when one did.
    #[must_use]
    pub const fn scope(&self) -> Option<Scope> {
        match self {
            Self::Resolved { scope, .. } | Self::Ambiguous { scope, .. } => Some(*scope),
            Self::Unresolved { .. } => None,
        }
    }

    /// The candidates an ambiguity holds, in order; empty otherwise.
    #[must_use]
    pub fn candidates(&self) -> &[SymbolRef] {
        match self {
            Self::Ambiguous { candidates, .. } => candidates,
            Self::Resolved { .. } | Self::Unresolved { .. } => &[],
        }
    }

    /// Whether this resolution produced an edge.
    #[must_use]
    pub const fn is_resolved(&self) -> bool {
        matches!(self, Self::Resolved { .. })
    }
}

/// One reference and the candidates that could have been meant.
///
/// The record this crate exists to produce: an ambiguous name is a fact about
/// the code, and the honest answer is to hand the list over rather than choose.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ambiguity {
    /// The symbol the reference is written inside.
    pub src: SymbolRef,
    /// Where it was written.
    pub site: Site,
    /// The name as written.
    pub name: String,
    /// The scope the candidates came from.
    pub scope: Scope,
    /// Every candidate, in `(project, key)` order.
    pub candidates: Vec<SymbolRef>,
}

/// One reference with no candidate anywhere.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unresolved {
    /// The symbol the reference is written inside.
    pub src: SymbolRef,
    /// Where it was written.
    pub site: Site,
    /// The name as written.
    pub name: String,
}

/// One reference written inside a symbol the table does not hold.
///
/// An edge has two endpoints and the graph refuses one it does not have, so this
/// is not an unresolved reference - it is a reference with nowhere to start.
/// Reported rather than dropped, because it means the caller's table and its
/// references disagree about which symbols exist.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unattributed {
    /// The symbol the reference claims to be written inside.
    pub src: SymbolRef,
    /// Where it was written.
    pub site: Site,
    /// The name as written.
    pub name: String,
}

/// What one resolution pass produced.
///
/// Rows, not counts: a caller that writes the edges needs them, and a caller
/// that logs wants the counts, which [`Resolved::counts`] derives. The order is
/// canonical after [`Resolved::sort`], which [`Resolver::resolve_all`] calls.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Resolved {
    /// The edges, all of them `resolved` or `heuristic`.
    pub edges: Vec<Edge>,
    /// The references with more than one candidate.
    pub ambiguous: Vec<Ambiguity>,
    /// The references with none.
    pub unresolved: Vec<Unresolved>,
    /// The references written inside a symbol the table does not hold.
    pub unattributed: Vec<Unattributed>,
}

impl Resolved {
    /// Put every list in its canonical order.
    ///
    /// Edges by source, site, kind and target; everything else by source, site
    /// and name. Two runs over the same input produce the same bytes, which is
    /// what [`Resolver::resolve_all`] guarantees and what a caller that appends
    /// rows restores by calling this again.
    pub fn sort(&mut self) {
        self.edges.sort_by(|left, right| {
            left.src()
                .project()
                .cmp(right.src().project())
                .then_with(|| left.src().key().cmp(right.src().key()))
                .then_with(|| edge_file(left).cmp(edge_file(right)))
                .then_with(|| edge_line(left).cmp(&edge_line(right)))
                .then_with(|| left.kind().cmp(&right.kind()))
                .then_with(|| left.dst().project().cmp(right.dst().project()))
                .then_with(|| left.dst().key().cmp(right.dst().key()))
        });
        self.ambiguous.sort_by(|left, right| {
            site_key(&left.src, &left.site, &left.name).cmp(&site_key(
                &right.src,
                &right.site,
                &right.name,
            ))
        });
        self.unresolved.sort_by(|left, right| {
            site_key(&left.src, &left.site, &left.name).cmp(&site_key(
                &right.src,
                &right.site,
                &right.name,
            ))
        });
        self.unattributed.sort_by(|left, right| {
            site_key(&left.src, &left.site, &left.name).cmp(&site_key(
                &right.src,
                &right.site,
                &right.name,
            ))
        });
    }

    /// How many rows of each kind the pass produced.
    #[must_use]
    pub fn counts(&self) -> Counts {
        let mut counts = Counts {
            ambiguous: self.ambiguous.len(),
            unresolved: self.unresolved.len(),
            unattributed: self.unattributed.len(),
            ..Counts::default()
        };
        for edge in &self.edges {
            match edge.confidence() {
                crate::replen_graph::Confidence::Resolved => counts.resolved += 1,
                crate::replen_graph::Confidence::Heuristic => counts.heuristic += 1,
                crate::replen_graph::Confidence::Exact
                | crate::replen_graph::Confidence::Unresolved => {}
            }
        }
        counts
    }
}

/// How many rows a pass produced, by kind.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    /// Edges at `resolved`.
    pub resolved: usize,
    /// Edges at `heuristic`.
    pub heuristic: usize,
    /// References with more than one candidate.
    pub ambiguous: usize,
    /// References with no candidate.
    pub unresolved: usize,
    /// References written inside a symbol the table does not hold.
    pub unattributed: usize,
}

/// Resolution over one workspace's definitions.
#[derive(Clone, Copy, Debug)]
pub struct Resolver<'a> {
    symbols: &'a Table,
    declared: &'a Declared,
    imports: &'a Imports,
}

impl<'a> Resolver<'a> {
    /// A resolver over these definitions, this declaration and this import
    /// graph.
    #[must_use]
    pub const fn new(symbols: &'a Table, declared: &'a Declared, imports: &'a Imports) -> Self {
        Self {
            symbols,
            declared,
            imports,
        }
    }

    /// Resolve one reference.
    ///
    /// See the module documentation for the ladder. The result is a
    /// [`Resolution`] rather than an [`Edge`] because an ambiguity is not an
    /// edge, and a caller that needs edges wants [`Resolver::resolve_all`],
    /// which draws them and reports the rest.
    #[must_use]
    pub fn resolve(&self, reference: &Reference) -> Resolution {
        if rank(reference.ceiling()) == 0 {
            // The producer said this reference cannot be resolved. A rule that
            // disagrees does not get to overrule it: confidence only moves
            // down.
            return Resolution::Unresolved {
                name: reference.name().to_owned(),
            };
        }
        for scope in [Scope::SameFile, Scope::SameModule, Scope::SameProject] {
            let found = self.candidates(reference, scope);
            if !found.is_empty() {
                return self.decide(reference, scope, found);
            }
        }
        let found = self.across_dependencies(reference);
        if found.is_empty() {
            return Resolution::Unresolved {
                name: reference.name().to_owned(),
            };
        }
        self.decide(reference, Scope::Declared, found)
    }

    /// Resolve every reference, draw the edges, and report the rest.
    ///
    /// The output is sorted, so two runs over the same input agree. A reference
    /// written inside a symbol the table does not hold is reported as
    /// [`Unattributed`] rather than turned into an edge the graph would refuse.
    #[must_use]
    pub fn resolve_all(&self, references: &[Reference]) -> Resolved {
        let mut resolved = Resolved::default();
        for reference in references {
            let src = reference.src();
            if self.symbols.get(src.project(), src.key()).is_none() {
                resolved.unattributed.push(Unattributed {
                    src: src.clone(),
                    site: reference.site(),
                    name: reference.name().to_owned(),
                });
                continue;
            }
            match self.resolve(reference) {
                Resolution::Resolved {
                    target,
                    scope: _,
                    confidence,
                } => {
                    let imported = self
                        .symbols
                        .get(target.project(), target.key())
                        .is_some_and(|definition| {
                            self.imports.confirms(
                                src.project(),
                                reference.file(),
                                definition.file(),
                            )
                        });
                    let provenance = if imported {
                        Provenance::Import
                    } else {
                        Provenance::Resolver
                    };
                    match edge_source(confidence, provenance) {
                        Some(source) => resolved.edges.push(
                            Edge::new(src.clone(), target, reference.kind(), source)
                                .at(reference.file(), reference.line()),
                        ),
                        None => resolved.unresolved.push(Unresolved {
                            src: src.clone(),
                            site: reference.site(),
                            name: reference.name().to_owned(),
                        }),
                    }
                }
                Resolution::Ambiguous {
                    name,
                    scope,
                    candidates,
                } => resolved.ambiguous.push(Ambiguity {
                    src: src.clone(),
                    site: reference.site(),
                    name,
                    scope,
                    candidates,
                }),
                Resolution::Unresolved { name } => resolved.unresolved.push(Unresolved {
                    src: src.clone(),
                    site: reference.site(),
                    name,
                }),
            }
        }
        resolved.sort();
        resolved
    }

    /// The definitions in one scope whose simple name matches.
    ///
    /// In `(project, key)` order, which is the table's order: the candidate list
    /// an ambiguity reports is therefore the same list every run.
    fn candidates(&self, reference: &Reference, scope: Scope) -> Vec<&'a Definition> {
        let mut found: Vec<&Definition> = self
            .symbols
            .named(reference.src().project(), reference.simple())
            .into_iter()
            .filter(|definition| in_scope(definition, scope, reference))
            .collect();
        sort_candidates(&mut found);
        found
    }

    /// The definitions the declaring projects hold for this name.
    fn across_dependencies(&self, reference: &Reference) -> Vec<&'a Definition> {
        let mut found: Vec<&Definition> = Vec::new();
        for dependency in self.declared.of(reference.src().project()) {
            found.extend(self.symbols.named(dependency, reference.simple()));
        }
        sort_candidates(&mut found);
        found
    }

    /// Choose among the candidates of one scope, or refuse to.
    fn decide(
        &self,
        reference: &Reference,
        scope: Scope,
        candidates: Vec<&'a Definition>,
    ) -> Resolution {
        let confirmed: Vec<&Definition> = candidates
            .iter()
            .copied()
            .filter(|definition| self.confirms(reference, definition, scope))
            .collect();
        // The import graph narrows, it does not widen: when nothing is
        // confirmed the full candidate set stands, and a single unconfirmed
        // candidate is a name match rather than a resolution.
        let rule = if confirmed.is_empty() {
            ApproximateConfidence::Heuristic
        } else {
            ApproximateConfidence::Resolved
        };
        let chosen = if confirmed.is_empty() {
            candidates
        } else {
            confirmed
        };
        if chosen.len() > 1 {
            return Resolution::Ambiguous {
                name: reference.name().to_owned(),
                scope,
                candidates: chosen
                    .iter()
                    .map(|definition| definition.symbol_ref().clone())
                    .collect(),
            };
        }
        let Some(target) = chosen.first() else {
            return Resolution::Unresolved {
                name: reference.name().to_owned(),
            };
        };
        Resolution::Resolved {
            target: target.symbol_ref().clone(),
            scope,
            confidence: meet(reference.ceiling(), rule),
        }
    }

    /// Whether this scope has evidence for the candidate beyond its name.
    fn confirms(&self, reference: &Reference, candidate: &Definition, scope: Scope) -> bool {
        match scope {
            // No language writes an import of the file it is already in, so
            // requiring one would make every same-file reference heuristic.
            // A declared dependency is the evidence for the cross-project
            // scope, which is ADR-0007's rule stated as code.
            Scope::SameFile | Scope::Declared => true,
            Scope::SameModule | Scope::SameProject => self.imports.confirms(
                reference.src().project(),
                reference.file(),
                candidate.file(),
            ),
        }
    }
}

/// Whether a definition is inside a scope at all.
///
/// `Declared` is not a containment test - it is a walk of the declaration, done
/// by [`Resolver::across_dependencies`] - so nothing is in it here.
fn in_scope(definition: &Definition, scope: Scope, reference: &Reference) -> bool {
    let project = reference.src().project();
    match scope {
        Scope::SameFile => definition.project() == project && definition.file() == reference.file(),
        Scope::SameModule => {
            definition.project() == project
                && module_of(definition.file()) == module_of(reference.file())
        }
        Scope::SameProject => definition.project() == project,
        Scope::Declared => false,
    }
}

/// The directory a path is in, or the empty string for a top-level file.
fn module_of(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(directory, _)| directory)
}

/// Sort candidates by project and key, the graph's identity order.
fn sort_candidates(candidates: &mut [&Definition]) {
    candidates.sort_by(|left, right| {
        left.project()
            .cmp(right.project())
            .then_with(|| left.key().cmp(right.key()))
    });
}

/// The edge source for a confidence, or nothing when there is no edge.
///
/// The only place this crate builds an [`EdgeSource`], and it cannot build a
/// precise one: [`ApproximateConfidence`] has no `exact` variant, so
/// [`EdgeSource::precise`] is not reachable from here.
const fn edge_source(
    confidence: ApproximateConfidence,
    provenance: Provenance,
) -> Option<EdgeSource> {
    match confidence {
        ApproximateConfidence::Resolved => Some(EdgeSource::resolved(provenance)),
        ApproximateConfidence::Heuristic => Some(EdgeSource::heuristic(provenance)),
        ApproximateConfidence::Unresolved => None,
    }
}

/// The file an edge was observed in, as a sort key.
fn edge_file(edge: &Edge) -> &str {
    edge.site().map_or("", |site| site.file.as_str())
}

/// The line an edge was observed at, as a sort key.
fn edge_line(edge: &Edge) -> u32 {
    edge.site().map_or(0, |site| site.line)
}

/// The identity of a reported reference, as a sort key.
fn site_key<'a>(
    src: &'a SymbolRef,
    site: &'a Site,
    name: &'a str,
) -> (&'a ProjectKey, &'a str, &'a str, u32, &'a str) {
    (
        src.project(),
        src.key(),
        site.file.as_str(),
        site.line,
        name,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_module_is_the_directory_a_file_sits_in() {
        assert_eq!(module_of("src/a.rs"), "src");
        assert_eq!(module_of("src/x/b.rs"), "src/x");
        assert_eq!(module_of("a.rs"), "");
    }
}
