//! Name resolution, confidence and ambiguity.
//!
//! # What this crate is for
//!
//! The approximate tier says what a file *writes*: a definition here, the text
//! `Counter::new` there, the paths it imports. It does not say what that text
//! *means*, and it must not - a name is not an identity. This crate turns those
//! raw references into edges, and it is built around one rule: **a guess never
//! masquerades as a fact.**
//!
//! # The four properties
//!
//! 1. **Confidence only moves down.** `exact` is a compiler's answer, and the
//!    schema refuses it from anything but a SCIP index
//!    (`CHECK (confidence <> 'exact' OR provenance = 'scip')`). This crate
//!    cannot even spell it: the only confidence it holds is
//!    [`crate::replen_graph::ApproximateConfidence`], which has no `exact` variant. Every
//!    resolution is capped by what its producer already allowed
//!    ([`Reference::capped`]) and combined by [`confidence::meet`], so no rule
//!    here can raise a claim - see [`confidence`].
//! 2. **Cross-project resolution follows a declared dependency and nothing
//!    else.** A name match across two projects with no declaration between them
//!    is never resolved, in either direction ([`Declared`], ADR-0007).
//! 3. **Ambiguity is recorded, not resolved arbitrarily.** A name with more than
//!    one candidate produces [`Resolution::Ambiguous`] with the list, and no
//!    edge. Picking one would be the failure this crate exists to prevent.
//! 4. **Resolution is deterministic.** Every collection is a `BTreeMap` or a
//!    sorted `Vec`; there is no hash iteration anywhere in the crate, and
//!    [`Resolved::sort`] defines the canonical order two runs must agree on.
//!
//! # What it takes, and why it takes it as data
//!
//! The crate census fixes this crate's dependencies to `replen-core`,
//! `replen-graph` and `replen-errors`. It therefore does **not** depend on
//! `replen-workspace` (which owns `Project::depends_on`), on `replen-extract` (which
//! owns the outline) or on `replen-index` (which owns the extractor seam). The
//! declaration, the import graph and the definitions arrive as values:
//!
//! - [`Declared`] is the compiled form of the registry's `depends_on`: the
//!   caller walks `Registry::projects()` and calls `declare` per project. This
//!   crate will not invent an entry, which is the whole point of ADR-0007.
//! - [`Imports`] is what the extractor reported per file
//!   (`crate::replen_index::Extraction::imports`).
//! - [`Definition`] and [`Reference`] are plain rows: a project-local key, a
//!   name, a file and a range or a line. `crate::replen_scip::Approximate` takes the same
//!   shape for the same reason - the resolver must not depend on the extractor
//!   at run time, or the precise tier could not stand alone.
//!
//! The two tiers are reconciled by [`merge()`]: a precise definition wins, and
//! an approximate one is kept only when no precise definition covers it.
//!
//! # Normalisation, and what it refuses to do
//!
//! Three normalisations, and no fourth:
//!
//! - a name is reduced to its last segment for lookup ([`simple_name`]), because
//!   a reference in another file writes `open` and a definition is stored as
//!   `Store::open`;
//! - an import path loses its `./` and its backslashes, and is compared with and
//!   without its extension ([`Imports::confirms`]), because Rust and Python
//!   write a module path without one;
//! - two sightings of one definition become one row ([`merge()`]), because the
//!   graph's identity is `(project, key)` and two rows for it cannot both be
//!   written.
//!
//! Nothing else is folded. Identifiers are case-sensitive, so `Open` and `open`
//! are two names and a resolver that lowercased them would resolve one to the
//! other; a suffix or a stem match would confirm a file the extractor never
//! named. Each of those is a guess, and a guess is what this crate exists to
//! keep out of the graph.
//!
//! # What this crate does not do
//!
//! - It does not read a version. There is no package identity here and no
//!   published artefact, so a resolution that depended on a released version
//!   does not exist - it is not approximate, it is unavailable (ADR-0007,
//!   decision 4).
//! - It does not answer "which projects depend on this one". That is staleness,
//!   not resolution.
//! - It does not write to the graph. It produces [`crate::replen_graph::Edge`] values; the
//!   writer is the caller's, and the schema's `CHECK` is the last defence.
//!
//! # Example
//!
//! ```
//! use replen_base::replen_graph::{EdgeKind, ProjectKey, Range, SymbolKind};
//! use replen_base::replen_resolve::{Declared, Definition, Imports, Reference, Resolver, Scope, Table};
//!
//! let core = ProjectKey::parse("core")?;
//! let caller = Definition::new(
//!     &core,
//!     "src/a.rs#run",
//!     "run",
//!     SymbolKind::Function,
//!     "src/a.rs",
//!     Range::point(0, 3),
//! )?;
//! let callee = Definition::new(
//!     &core,
//!     "src/a.rs#open",
//!     "open",
//!     SymbolKind::Function,
//!     "src/a.rs",
//!     Range::point(2, 3),
//! )?;
//! let target = callee.symbol_ref().clone();
//! let table = Table::new([caller.clone(), callee]);
//! let declared = Declared::default();
//! let imports = Imports::default();
//! let resolver = Resolver::new(&table, &declared, &imports);
//! let reference = Reference::new(caller.symbol_ref().clone(), "open", EdgeKind::Calls, "src/a.rs", 1)?;
//! let resolution = resolver.resolve(&reference);
//! assert_eq!(resolution.scope(), Some(Scope::SameFile));
//! assert_eq!(resolution.target(), Some(&target));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

#![deny(missing_docs)]

pub mod confidence;
pub mod context;
pub mod definition;
pub mod error;
pub mod merge;
pub mod reference;
pub mod resolve;

pub use confidence::{ALL, CEILING, meet, rank, within};
pub use context::{Declared, Imports};
pub use definition::{Definition, Table, simple_name};
pub use error::ResolveError;
pub use merge::{Merged, merge};
pub use reference::Reference;
pub use resolve::{
    Ambiguity, Counts, Resolution, Resolved, Resolver, Scope, Unattributed, Unresolved,
};
