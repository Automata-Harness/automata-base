//! Walking the project roots: what counts as a source file.
//!
//! The walk is `ignore`'s, not a hand-written one. `.gitignore` is a small
//! language with negation, anchoring, directory-only patterns and a
//! precedence order that is easy to get nearly right; `ignore` is the
//! implementation ripgrep ships, so the files this crate indexes are the files
//! `rg` searches. A second matcher would be a second answer to "is this file in
//! the project".
//!
//! Four things are filtered, each for its own reason:
//!
//! - **`.gitignore`, `.ignore`, `.git/info/exclude`** - the tree's own opinion.
//!   The *global* git ignore file is deliberately not read: it lives in the
//!   user's home directory, so honouring it would make the index depend on whose
//!   machine ran it.
//! - **The workspace ignore list**, from the project registry (K3.1). It is the
//!   workspace's opinion, layered on the tree's, and it is a list of gitignore
//!   patterns because that is the language everyone already knows.
//! - **Binary files**, sniffed by a NUL byte in the first few kilobytes. A
//!   source extractor given a PNG produces nonsense symbols, and the file is
//!   large, so it is cheaper to refuse it here.
//! - **Files over a size cap**, because a 200 MB generated file is not source
//!   and parsing it would blow the pass's budget.
//!
//! A fifth filter is structural: a directory that is *another project's root* is
//! not descended into. The registry's `by_path` attributes a file to the longest
//! matching root, and the walk has to agree with it, or an inner project's files
//! would be indexed twice - once under each project, with two different symbol
//! identities for the same definition.

use std::collections::BTreeSet;
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use crate::replen_workspace::{Language, Project, Registry};
use ignore::WalkBuilder;
use ignore::gitignore::{Gitignore, GitignoreBuilder};

use crate::replen_index::error::IndexError;
use crate::replen_index::work::FileKey;

/// How a discovery walk is configured.
#[derive(Clone, Debug)]
pub struct DiscoverySettings {
    /// The largest file, in bytes, that will be indexed.
    pub max_file_bytes: u64,
    /// How much of a file is read to decide whether it is binary.
    pub binary_sniff_bytes: usize,
    /// The workspace's own ignore patterns, on top of `.gitignore`.
    pub ignore: Vec<String>,
}

impl Default for DiscoverySettings {
    fn default() -> Self {
        Self {
            // 2 MiB: larger than any hand-written source file, smaller than the
            // generated artefacts that would otherwise dominate a pass.
            max_file_bytes: 2 * 1024 * 1024,
            binary_sniff_bytes: 8 * 1024,
            ignore: Vec::new(),
        }
    }
}

/// What a walk skipped, by reason.
///
/// Counted rather than logged one line at a time: a walk over a real tree skips
/// tens of thousands of files, and the number that matters is the shape of the
/// skips, not their names.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SkipCounts {
    /// Files whose extension maps to no language this build knows.
    pub unknown_language: usize,
    /// Files in a language the owning project did not declare.
    pub undeclared_language: usize,
    /// Files over [`DiscoverySettings::max_file_bytes`].
    pub too_large: usize,
    /// Files that look binary.
    pub binary: usize,
    /// Paths that are not valid UTF-8 and so cannot be a project-relative path.
    pub unrepresentable: usize,
}

/// One file discovery found.
#[derive(Clone, Debug)]
pub struct SourceFile {
    /// The file, as the graph identifies it.
    pub key: FileKey,
    /// Where it is on disk.
    pub absolute: PathBuf,
    /// The language the extension names, as the project declared it.
    pub language: Language,
    /// The size in bytes.
    pub size: u64,
}

/// The result of a walk.
#[derive(Clone, Debug, Default)]
pub struct Discovered {
    /// The files, sorted by project and path.
    pub files: Vec<SourceFile>,
    /// What was skipped, by reason.
    pub skipped: SkipCounts,
}

/// A walk over every project root of a workspace.
pub struct Discovery<'a> {
    registry: &'a Registry,
    settings: DiscoverySettings,
}

impl<'a> Discovery<'a> {
    /// A walk over `registry`, with `settings`.
    #[must_use]
    pub const fn new(registry: &'a Registry, settings: DiscoverySettings) -> Self {
        Self { registry, settings }
    }

    /// The settings this walk uses.
    #[must_use]
    pub const fn settings(&self) -> &DiscoverySettings {
        &self.settings
    }

    /// Walk every project, in registry order.
    ///
    /// # Errors
    ///
    /// Returns [`IndexError::Walk`] when the walker cannot enter a directory or
    /// when a `.gitignore` pattern the workspace or a project declares does not
    /// parse, [`IndexError::Io`] when a candidate's metadata or first bytes
    /// cannot be read, and [`IndexError::Graph`] when a registry project's id is
    /// not a graph project key.
    pub fn discover(&self) -> Result<Discovered, IndexError> {
        let mut discovered = Discovered::default();
        for project in self.registry.projects() {
            let found = self.discover_project(project)?;
            discovered.files.extend(found.files);
            discovered.skipped.unknown_language += found.skipped.unknown_language;
            discovered.skipped.undeclared_language += found.skipped.undeclared_language;
            discovered.skipped.too_large += found.skipped.too_large;
            discovered.skipped.binary += found.skipped.binary;
            discovered.skipped.unrepresentable += found.skipped.unrepresentable;
        }
        discovered.files.sort_by(|a, b| a.key.cmp(&b.key));
        Ok(discovered)
    }

    /// Walk one project.
    ///
    /// # Errors
    ///
    /// Returns [`IndexError::Walk`] when the walker cannot enter a directory or
    /// when the workspace's or the project's ignore patterns do not parse,
    /// [`IndexError::Io`] when a candidate's metadata or first bytes cannot be
    /// read, and [`IndexError::Graph`] when the project's id is not a graph
    /// project key.
    pub fn discover_project(&self, project: &Project) -> Result<Discovered, IndexError> {
        let root = project.root();
        let key = project_key(project)?;
        let declared: BTreeSet<&str> = project
            .languages()
            .iter()
            .map(Language::as_str)
            .collect::<BTreeSet<_>>();
        let workspace_ignore = self.ignore_matcher(project)?;

        // A directory that is another project's root belongs to that project.
        // Only the roots *below* this one can appear in this walk, and comparing
        // the paths is enough because the registry canonicalised all of them.
        let nested: Vec<PathBuf> = self
            .registry
            .projects()
            .filter(|other| other.id() != project.id())
            .map(|other| other.root().to_path_buf())
            .filter(|other| other.starts_with(root))
            .collect();

        let mut walker = WalkBuilder::new(root);
        walker
            // Hidden files are skipped: `.git`, `.replen`, `.venv` and `.cache` are
            // not source, and the ignore files already say so for the ones that
            // matter.
            .hidden(true)
            .git_ignore(true)
            .git_exclude(true)
            // The global git ignore lives in the user's home directory, so it is
            // host state: honouring it would make two machines index different
            // trees.
            .git_global(false)
            .ignore(true)
            .parents(true)
            // `.gitignore` applies even when the directory is not a checkout.
            // A workspace may index a vendored copy of a tree, and refusing to
            // read its ignore file because it has no `.git` would index build
            // output.
            .require_git(false)
            .follow_links(false)
            .sort_by_file_path(Ord::cmp);

        let own_root = root.to_path_buf();
        walker.filter_entry(move |entry| {
            let path = entry.path();
            if path == own_root {
                return true;
            }
            if nested.iter().any(|other| other == path) {
                return false;
            }
            let is_dir = entry.file_type().is_some_and(|kind| kind.is_dir());
            !workspace_ignore
                .matched_path_or_any_parents(path, is_dir)
                .is_ignore()
        });

        let mut found = Discovered::default();
        for entry in walker.build() {
            let entry = entry.map_err(|error| IndexError::Walk {
                path: root.to_path_buf(),
                reason: error.to_string(),
            })?;
            if !entry.file_type().is_some_and(|kind| kind.is_file()) {
                continue;
            }
            let path = entry.path();
            let Some(language) = language_of(path) else {
                found.skipped.unknown_language += 1;
                continue;
            };
            if !declared.contains(language.as_str()) {
                found.skipped.undeclared_language += 1;
                continue;
            }
            let size = entry
                .metadata()
                .map_err(|error| IndexError::Io {
                    path: path.to_path_buf(),
                    source: std::io::Error::other(error.to_string()),
                })?
                .len();
            if size > self.settings.max_file_bytes {
                found.skipped.too_large += 1;
                continue;
            }
            if self.is_binary(path)? {
                found.skipped.binary += 1;
                continue;
            }
            let Some(relative) = relative_path(root, path) else {
                found.skipped.unrepresentable += 1;
                continue;
            };
            found.files.push(SourceFile {
                key: FileKey::new(key.clone(), relative),
                absolute: path.to_path_buf(),
                language,
                size,
            });
        }
        found.files.sort_by(|a, b| a.key.cmp(&b.key));
        Ok(found)
    }

    /// The ignore list as a gitignore matcher rooted at `root`.
    ///
    /// Two lists, one matcher: the workspace's own patterns (from
    /// [`DiscoverySettings::ignore`]) and the project's (from the registry, K3.1).
    /// They are the same language - gitignore patterns - so they are layered in
    /// one matcher rather than checked twice, and a pattern in either one excludes
    /// the file.
    ///
    /// The patterns come from the registry, which refused anything empty,
    /// non-ASCII or carrying whitespace, so a malformed pattern here is a
    /// programming error rather than user input - and it is still reported
    /// rather than dropped, because a pattern that silently matches nothing
    /// indexes a directory the workspace asked it not to.
    fn ignore_matcher(&self, project: &Project) -> Result<Gitignore, IndexError> {
        let root = project.root();
        let mut builder = GitignoreBuilder::new(root);
        for pattern in self.settings.ignore.iter().chain(project.ignore()) {
            builder
                .add_line(None, pattern)
                .map_err(|error| IndexError::Walk {
                    path: root.to_path_buf(),
                    reason: format!("`{pattern}` is not a gitignore pattern: {error}"),
                })?;
        }
        builder.build().map_err(|error| IndexError::Walk {
            path: root.to_path_buf(),
            reason: error.to_string(),
        })
    }

    /// Whether the first few kilobytes of `path` contain a NUL byte.
    ///
    /// The heuristic every tool uses, and the reason it works: a text file in
    /// any of the encodings this build reads cannot contain a NUL, and almost
    /// every binary format contains one early.
    fn is_binary(&self, path: &Path) -> Result<bool, IndexError> {
        let mut file = fs::File::open(path).map_err(|source| IndexError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        let mut sniff = vec![0_u8; self.settings.binary_sniff_bytes];
        let mut read = 0;
        while read < sniff.len() {
            match file.read(&mut sniff[read..]) {
                Ok(0) => break,
                Ok(count) => read += count,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                Err(source) => {
                    return Err(IndexError::Io {
                        path: path.to_path_buf(),
                        source,
                    });
                }
            }
        }
        Ok(sniff[..read].contains(&0))
    }
}

/// The language an extension names, when this build knows one.
///
/// The table is discovery's, not the extractor's: discovery decides *which files
/// are source*, and the extractor decides whether it can parse them. A language
/// missing here is a file this crate never looks at; a language present here and
/// unsupported by the extractor is a file that is discovered and then refused by
/// name, which is the failure a reader can act on.
///
/// The list is K3.4's eight: Rust, C++, Luau, Python, TypeScript, Bash, JSON and
/// GLSL. `.h` is attributed to C++ because the item's language list has no plain
/// `c`; a project that declares `c` will not receive its headers, which is a
/// limitation to record rather than a guess to make.
const EXTENSIONS: &[(&str, &str)] = &[
    ("rs", "rust"),
    ("c", "c++"),
    ("cc", "c++"),
    ("cpp", "c++"),
    ("cxx", "c++"),
    ("h", "c++"),
    ("hh", "c++"),
    ("hpp", "c++"),
    ("hxx", "c++"),
    ("luau", "luau"),
    ("lua", "luau"),
    ("py", "python"),
    ("pyi", "python"),
    ("ts", "typescript"),
    ("tsx", "typescript"),
    ("mts", "typescript"),
    ("cts", "typescript"),
    ("sh", "bash"),
    ("bash", "bash"),
    ("json", "json"),
    ("glsl", "glsl"),
    ("vert", "glsl"),
    ("frag", "glsl"),
    ("comp", "glsl"),
];

/// The language of `path`, by extension.
///
/// Public because the pass re-derives a touched file's language: a watcher event
/// carries a path and nothing else, and a file that was renamed from `.rs` to
/// `.png` must not be parsed as Rust.
#[must_use]
pub fn language_of(path: &Path) -> Option<Language> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    let name = EXTENSIONS
        .iter()
        .find(|(known, _)| *known == extension)
        .map(|(_, language)| *language)?;
    Language::new(name).ok()
}

/// The project-relative path, with `/` separators.
///
/// `None` when the path is not UTF-8 or when it escapes the root: the graph
/// stores paths as text and a symbol key embeds one, so a path that cannot be
/// written down is not a path this crate can index.
fn relative_path(root: &Path, path: &Path) -> Option<String> {
    let relative = path.strip_prefix(root).ok()?;
    let mut parts = Vec::new();
    for component in relative.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_str()?),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

/// The graph's key for a project.
///
/// The registry's slug rule and the graph's are the same rule written twice (the
/// graph restates it because the crate census keeps `replen-workspace` out of its
/// dependencies), so this conversion cannot fail for a registry that loaded - and
/// it is still a `Result`, because "cannot fail" is a claim a type should carry.
pub(crate) fn project_key(
    project: &Project,
) -> Result<crate::replen_graph::ProjectKey, IndexError> {
    Ok(crate::replen_graph::ProjectKey::parse(
        project.id().as_str(),
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_extension_names_a_language() {
        assert_eq!(
            language_of(Path::new("src/main.rs")).map(|l| l.as_str().to_owned()),
            Some(String::from("rust"))
        );
        assert_eq!(
            language_of(Path::new("a/b/c.tsx")).map(|l| l.as_str().to_owned()),
            Some(String::from("typescript"))
        );
        assert_eq!(
            language_of(Path::new("shader.vert")).map(|l| l.as_str().to_owned()),
            Some(String::from("glsl"))
        );
        assert!(language_of(Path::new("README")).is_none());
        assert!(language_of(Path::new("image.png")).is_none());
    }

    #[test]
    fn a_relative_path_uses_forward_slashes() {
        assert_eq!(
            relative_path(Path::new("/w/core"), Path::new("/w/core/src/a.rs")),
            Some(String::from("src/a.rs"))
        );
        assert_eq!(
            relative_path(Path::new("/w/core"), Path::new("/w/core")),
            None
        );
        assert_eq!(
            relative_path(Path::new("/w/core"), Path::new("/w/other/a.rs")),
            None
        );
    }
}
