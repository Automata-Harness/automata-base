//! The workspace manifest and project registry.
//!
//! A workspace is a directory with a `.automata/` in it, and it hosts one or more
//! projects. A project is a tree of source the harness indexes, and its
//! [`ProjectId`] scopes everything derived from that tree: the code graph, the
//! vault, the coverage matrix, the skills. Two checkouts in one workspace must
//! not share a symbol identity, which is why the id is a declared slug and not
//! a hash of the path: moving a project keeps its graph, and renaming its
//! directory changes nothing.
//!
//! ```no_run
//! use automata_workspace::Registry;
//!
//! let registry = Registry::load(std::path::Path::new("."))?;
//! for project in registry.projects() {
//!     println!("{} at {}", project.id(), project.root().display());
//! }
//! # Ok::<(), automata_workspace::WorkspaceError>(())
//! ```
//!
//! # The registry
//!
//! `.automata/projects.toml` declares the projects. `version` is required and is
//! checked against [`automata_core::SCHEMA`], in the same `major.minor` form as
//! every other layer document.
//!
//! ```toml
//! version = "1.0"
//!
//! [[project]]
//! id = "core"
//! name = "Core"
//! root = "crates/core"
//! languages = ["rust"]
//! ignore = ["target/**"]
//! build = ["cargo"]
//! default_branch = "main"
//! ```
//!
//! `id`, `name`, `root` and `languages` are required; `ignore`, `build`,
//! `default_branch`, `parent` and `depends_on` are optional. An unknown key is a
//! refusal that names the file and the key, at the top level as well as inside a
//! project, never a silently ignored typo.
//!
//! A large workspace may split its projects into fragments, one file per
//! project under `.automata/projects/*.toml`, each holding a single project table:
//!
//! ```toml
//! id = "core"
//! name = "Core"
//! root = "crates/core"
//! languages = ["rust"]
//! ```
//!
//! Fragments are read in file-name order and merged with the inline projects
//! by id. A duplicate id is a refusal rather than a last-wins overwrite: in a
//! config file, last-wins is how a project disappears without anyone noticing.
//! The id in the document is authoritative, so a renamed fragment file keeps
//! its project.
//!
//! A workspace that declares no project is a typed refusal naming `automata init`,
//! because a registry with nothing in it is a workspace that was never
//! finished.
//!
//! # Identity
//!
//! An id is a slug: it starts with a lowercase letter, continues with
//! lowercase letters, digits, `-` and `_`, and is at most 64 characters. It is
//! compared exactly, so `Core` is refused rather than folded onto `core`: an
//! identity that silently changes spelling is not an identity.
//!
//! # Languages
//!
//! A [`Language`] is validated by *shape*, not against a closed set. The
//! registry is not the extractor: which languages can be parsed is
//! `automata-extract`'s question (K3.4), and a closed enumeration here would be a
//! second copy of that answer, refusing a language the build does support the
//! day the extractor lands. What this crate refuses is a name that cannot be a
//! language at all - empty, non-ASCII, whitespace, punctuation outside `+`,
//! `#`, `-` and `_`. Case is folded, because a language name is a vocabulary
//! word rather than an identity: `Rust` and `rust` are one language, and a
//! project that declares both declares it once.
//!
//! # Nesting
//!
//! A project root may contain another project's root. That is legal when the
//! inner project declares `parent`, and refused otherwise:
//!
//! - two ids on one root is refused: one directory cannot be two projects;
//! - a root inside another root with no `parent` is refused, naming both
//!   projects: an undeclared nested root has its files claimed twice;
//! - a `parent` that is not the *nearest* enclosing project is refused: the
//!   declaration would describe a tree that does not exist;
//! - a `parent` whose root does not contain the child's root is refused;
//! - a root outside the workspace is refused: the daemon owns one workspace,
//!   and the index it writes lives under that workspace.
//!
//! Roots are canonicalised on load, so a symlink that lands one project inside
//! another is caught by the same rules rather than by a second mechanism.
//! [`Registry::by_path`] attributes a file to the project with the longest
//! matching root, which is what makes a nested root resolve to the inner
//! project rather than to its parent.
//!
//! # Dependencies
//!
//! A project may declare the projects it uses:
//!
//! ```toml
//! [[project]]
//! id = "app"
//! name = "App"
//! root = "app"
//! languages = ["rust"]
//! depends_on = ["core"]
//! ```
//!
//! This is the only thing that lets resolution cross from one project to
//! another: a name match across two projects with no declared dependency is
//! never resolved (ADR-0007). Three shapes are refused when the workspace is
//! read, because resolution walks this graph and each one breaks the walk:
//!
//! - a dependency on an id no project declares, naming the file, the project
//!   and the id: a dependency that is silently dropped is a real one removed by
//!   a typo, with nothing left to notice it;
//! - a project that depends on itself, which has its own message;
//! - a cycle, naming every project in it: `a -> b -> a` is an infinite walk,
//!   not a resolution order.
//!
//! `parent` is not a dependency. It says whose root contains this project's,
//! which is a fact about the paths; `depends_on` says which project this one
//! uses, which is a fact about the code. A nested project need not depend on its
//! parent, and a dependency need not be nested.
//!
//! ## What a dependency can mean
//!
//! There is no version in this declaration, and the reason is that there is
//! nothing to version. This harness indexes checkouts, not published packages:
//! it has no registry, no package identity and no artefact. A declared
//! dependency resolves against the project as it is present in the workspace, at
//! HEAD, and a resolution that depended on a released version is not available
//! at all.
//!
//! This is **not** Sourcegraph's package-version resolution, which is
//! version-aware because it reads published package identities. `depends_on`
//! claims only that two checkouts are related. A pinned revision is therefore
//! refused rather than accepted and ignored: a pin this build cannot check is a
//! promise it cannot keep.
//!
//! # Why the registry is a file of its own
//!
//! `SPEC.md` section 3 originally put projects in `.automata/workspace.toml`, beside
//! models, budgets, routing and gates. They are not the same kind of data: a
//! settings file is written once and read by a resolver that layers and merges
//! it, while a registry grows with every project and must be read exactly as
//! written. Sharing the file produced three defects, and each one is why the
//! split exists:
//!
//! - **`automata-config` refused the project table**, so adding a registry made the
//!   repository's own configuration invalid. Teaching its schema the table
//!   would have meant a second schema for one table, which is the drift the
//!   repository already fixed once for a tool backend name.
//! - **The layered merge would have replaced the array.** `automata-config` merges
//!   arrays by replacement, so a `[[project]]` list read through it would be
//!   overwritten wholesale by any higher layer that mentioned it - a project
//!   disappearing silently, which is the failure this crate exists to prevent.
//! - **Two readers, two meanings.** One file read by a merging resolver and by
//!   a strict one disagrees with itself the first time a project layer sets
//!   anything.
//!
//! So `.automata/workspace.toml` is `automata-config`'s, and `.automata/projects.toml` is this
//! crate's. `automata-config` skips the second by name and never parses it, which
//! keeps its `deny_unknown_fields` absolute for every file it does read: a
//! mistyped setting is still a refusal. This crate, owning its file, refuses an
//! unknown key at the top level too, which a shared file made impossible.
//!
//! The two are adjacent and must not be confused:
//!
//! | Path | Owner | Holds |
//! |---|---|---|
//! | `.automata/workspace.toml` | `automata-config` | name, state and cache directories, and later routing and budgets |
//! | `.automata/projects.toml` | this crate | the project registry |
//! | `.automata/projects/*.toml` | this crate | one project per file, for a large workspace |
//! | `.automata/projects/<name>/` | `automata-config` | that project's settings layer |

#![deny(missing_docs)]

mod error;
mod language;
mod manifest;
mod project;
mod registry;

pub use error::WorkspaceError;
pub use language::{Language, LanguageError};
pub use manifest::{fragments_path, manifest_path};
pub use project::{Project, ProjectId, ProjectIdError};
pub use registry::Registry;
