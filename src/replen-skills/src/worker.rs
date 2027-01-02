//! Purity verification and the permissions a worker may hold.
//!
//! A skill's `[python].pure` is a declaration, and a declaration is not a
//! verification: a module that says it is pure and then `import os` at module
//! scope is a module that reaches the filesystem the moment the REPL imports
//! it. This module reads the Python that a skill ships with the same
//! tree-sitter grammar the code graph uses and decides, from the source,
//! whether the declaration can stand. A pure module is therefore *verified*
//! pure, and a module that imports a blocked module at import time is
//! [`Purity::Refused`] with the module, the file, the line and the reason.
//!
//! # What "at import time" means
//!
//! An `import` statement executes when its enclosing scope executes. At module
//! scope that is the import of the module itself; inside a function body it is
//! only when the function is called, and a pure function that imports a host
//! module lazily is still a function nobody may call with host access. The scan
//! reports an import under a `function_definition` or a `lambda` as deferred,
//! and every other import - including one under `if`, `try` or a class body -
//! as import time.
//!
//! Every `.py` file the skill ships is scanned, not only the declared module:
//! a helper imported at module scope runs with the importing module's
//! authority, and a blocked import in the helper is the same defect one file
//! away. A helper nothing imports is scanned too; refusing a module no code
//! reaches is the direction that costs least.
//!
//! # The blocked table is the runtime's
//!
//! The categories and module names are the runtime's own table
//! (`python/replen_runtime/policy/imports.py`), not a second policy. The Rust copy
//! exists because this crate cannot import Python; a test reads the Python
//! source and refuses a disagreement in either direction, so a module blocked
//! in the cell and absent here would be a red build rather than a hole.
//!
//! # Permissions are intersected, never widened
//!
//! [`PermissionSet::from_skill`] turns `[permissions]` into absolute paths.
//! [`PermissionSet::intersect`] meets that declaration with the caller's own
//! set: a skill that declares `write:crates` under a caller that holds only
//! `read:crates` gets `read:crates`, and a declaration the caller covers
//! nowhere gets nothing. [`EffectivePermissions::narrowings`] names every grant
//! that was reduced or removed, so the refusal a model reads says which
//! permission it asked for and did not get rather than only that the call
//! failed. [`PermissionSet::is_subset_of`] is the property the worker host
//! asserts before it starts a process: a worker is never handed a grant its
//! caller does not hold.
//!
//! # What this module does not do
//!
//! It starts no process and speaks no protocol. The worker's lifecycle - the
//! launcher, the pipes, cancellation and the sandbox profile - belongs to
//! `replen-cli`'s `skill.call` handler, which is the one caller that can build a
//! profile and own a process group. This module decides *whether* a skill is a
//! worker and *what it may hold*; the host decides how to run it.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use tree_sitter::{Node, Parser};

use crate::replen_skills::schema::{Access, Grant, Permissions, Skill};

/// What a skill's Python is, after the declaration has been checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Purity {
    /// The declaration says pure, and every shipped module imports no blocked
    /// module at import time.
    Pure,
    /// The declaration says `pure = false`: the module runs in a worker.
    Worker,
    /// The declaration says pure, but a module imports a blocked module at
    /// import time. The imports are the reason, one per occurrence.
    Refused(Vec<BlockedImport>),
    /// The skill ships no Python, so there is nothing to import or run.
    NoPython,
}

impl Purity {
    /// Whether this skill may be imported directly into the cell.
    #[must_use]
    pub const fn is_pure(&self) -> bool {
        matches!(self, Self::Pure)
    }

    /// Whether this skill runs in a worker.
    #[must_use]
    pub const fn is_worker(&self) -> bool {
        matches!(self, Self::Worker)
    }

    /// The blocked imports that refused a pure declaration, when there are any.
    #[must_use]
    pub fn blocked(&self) -> &[BlockedImport] {
        match self {
            Self::Refused(imports) => imports,
            Self::Pure | Self::Worker | Self::NoPython => &[],
        }
    }
}

/// One import that makes a pure declaration false.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockedImport {
    file: PathBuf,
    line: usize,
    module: String,
    category: Category,
}

impl BlockedImport {
    /// The module's root, as the policy decides it: `os` for `os.path`.
    #[must_use]
    pub fn module(&self) -> &str {
        &self.module
    }

    /// The policy category, as `docs/skills.md` and the runtime spell it.
    #[must_use]
    pub const fn category(&self) -> &'static str {
        self.category.as_str()
    }

    /// Why the category is blocked, in one clause.
    #[must_use]
    pub const fn why(&self) -> &'static str {
        self.category.why()
    }

    /// What the skill should do instead.
    #[must_use]
    pub const fn alternative(&self) -> &'static str {
        self.category.alternative()
    }

    /// The file the import is written in.
    #[must_use]
    pub fn file(&self) -> &Path {
        &self.file
    }

    /// The one-based line the import starts on.
    #[must_use]
    pub const fn line(&self) -> usize {
        self.line
    }
}

impl fmt::Display for BlockedImport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "`{}` at {}:{} imports a {} module: {}; {}",
            self.module,
            self.file.display(),
            self.line,
            self.category.as_str(),
            self.why(),
            self.alternative()
        )
    }
}

/// Why a skill's Python could not be read well enough to classify it.
#[derive(Debug)]
pub enum PurityError {
    /// A file or a directory could not be read.
    Read {
        /// The path that could not be read.
        path: PathBuf,
        /// The operating system's reason.
        source: io::Error,
    },
    /// The tree-sitter parser could not be built. This is a build defect, not a
    /// property of the skill.
    Parser {
        /// The file the parser was about to read.
        path: PathBuf,
        /// The parser's message.
        message: String,
    },
    /// The module is not valid Python, so it cannot be imported by any
    /// interpreter and its imports cannot be known.
    Syntax {
        /// The file that does not parse.
        path: PathBuf,
    },
}

impl fmt::Display for PurityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read { path, source } => {
                write!(f, "{} could not be read: {source}", path.display())
            }
            Self::Parser { path, message } => write!(
                f,
                "the Python parser could not be built for {}: {message}",
                path.display()
            ),
            Self::Syntax { path } => write!(
                f,
                "{} is not valid Python; a pure skill's imports cannot be verified",
                path.display()
            ),
        }
    }
}

impl std::error::Error for PurityError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Read { source, .. } => Some(source),
            Self::Parser { .. } | Self::Syntax { .. } => None,
        }
    }
}

/// Classify one skill's Python.
///
/// # Errors
///
/// [`PurityError`] when a shipped file cannot be read, when the parser cannot
/// be built, or when a file is not valid Python. A refused declaration is not
/// an error: it is [`Purity::Refused`] with the imports that caused it.
pub fn classify(skill: &Skill) -> Result<Purity, PurityError> {
    let Some(python) = skill.python() else {
        return Ok(Purity::NoPython);
    };
    if !python.pure() {
        return Ok(Purity::Worker);
    }
    let mut blocked = Vec::new();
    for file in python_files(skill.directory())? {
        scan(&file, &mut blocked)?;
    }
    blocked.sort_by(|left, right| {
        (left.file(), left.line(), left.module()).cmp(&(right.file(), right.line(), right.module()))
    });
    if blocked.is_empty() {
        Ok(Purity::Pure)
    } else {
        Ok(Purity::Refused(blocked))
    }
}

/// Every `.py` file under `root`, in path order.
fn python_files(root: &Path) -> Result<Vec<PathBuf>, PurityError> {
    let mut files = Vec::new();
    collect(root, &mut files)?;
    files.sort();
    Ok(files)
}

/// Walk one directory without following a symlink.
fn collect(directory: &Path, files: &mut Vec<PathBuf>) -> Result<(), PurityError> {
    let entries = fs::read_dir(directory).map_err(|source| PurityError::Read {
        path: directory.to_path_buf(),
        source,
    })?;
    for entry in entries {
        let entry = entry.map_err(|source| PurityError::Read {
            path: directory.to_path_buf(),
            source,
        })?;
        let file_type = entry.file_type().map_err(|source| PurityError::Read {
            path: entry.path(),
            source,
        })?;
        if file_type.is_dir() {
            if entry.file_name() == "__pycache__" {
                continue;
            }
            collect(&entry.path(), files)?;
        } else if file_type.is_file()
            && entry
                .path()
                .extension()
                .is_some_and(|extension| extension == "py")
        {
            files.push(entry.path());
        }
    }
    Ok(())
}

/// Read one module and append every blocked import it runs at import time.
fn scan(path: &Path, blocked: &mut Vec<BlockedImport>) -> Result<(), PurityError> {
    let source = fs::read(path).map_err(|source| PurityError::Read {
        path: path.to_path_buf(),
        source,
    })?;
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_python::LANGUAGE.into())
        .map_err(|error| PurityError::Parser {
            path: path.to_path_buf(),
            message: error.to_string(),
        })?;
    let tree = parser
        .parse(&source, None)
        .ok_or_else(|| PurityError::Parser {
            path: path.to_path_buf(),
            message: "the parser returned no tree".to_owned(),
        })?;
    if tree.root_node().has_error() {
        return Err(PurityError::Syntax {
            path: path.to_path_buf(),
        });
    }
    visit(tree.root_node(), &source, path, blocked);
    Ok(())
}

/// Visit one node and its named children.
fn visit(node: Node, source: &[u8], path: &Path, blocked: &mut Vec<BlockedImport>) {
    if matches!(node.kind(), "import_statement" | "import_from_statement") && at_import_time(node) {
        for module in roots(node, source) {
            if let Some(category) = blocked_category(&module) {
                blocked.push(BlockedImport {
                    file: path.to_path_buf(),
                    line: node.start_position().row + 1,
                    module,
                    category,
                });
            }
        }
    }
    let mut walk = node.walk();
    for child in node.named_children(&mut walk) {
        visit(child, source, path, blocked);
    }
}

/// Whether an import statement runs while its module is being imported.
fn at_import_time(node: Node) -> bool {
    let mut parent = node.parent();
    while let Some(ancestor) = parent {
        if matches!(ancestor.kind(), "function_definition" | "lambda") {
            return false;
        }
        parent = ancestor.parent();
    }
    true
}

/// The module roots one import statement decides on.
///
/// `import os.path` and `from os.path import join` are both a decision about
/// `os`: a submodule has the package's authority. A relative import is a
/// module the skill ships, and it is scanned as a file of its own rather than
/// as a blocked name.
fn roots(node: Node, source: &[u8]) -> Vec<String> {
    let mut modules = Vec::new();
    if node.kind() == "import_statement" {
        let mut walk = node.walk();
        for name in node.children_by_field_name("name", &mut walk) {
            let dotted = if name.kind() == "aliased_import" {
                name.child_by_field_name("name").unwrap_or(name)
            } else {
                name
            };
            if let Some(root) = dotted
                .named_child(0)
                .and_then(|identifier| identifier.utf8_text(source).ok())
            {
                modules.push(root.to_owned());
            }
        }
    } else if let Some(module) = node.child_by_field_name("module_name")
        && module.kind() == "dotted_name"
        && let Some(root) = module
            .named_child(0)
            .and_then(|identifier| identifier.utf8_text(source).ok())
    {
        modules.push(root.to_owned());
    }
    modules
}

/// The policy category a module root is blocked under, if it is.
fn blocked_category(module: &str) -> Option<Category> {
    BLOCKED
        .iter()
        .find(|(name, _)| *name == module)
        .map(|(_, category)| *category)
}

/// The categories a refusal can name. Closed, like the runtime's table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Category {
    Process,
    Network,
    Filesystem,
    Native,
    DynamicImport,
    Serialization,
    Introspection,
    Concurrency,
    Output,
}

impl Category {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Process => "process",
            Self::Network => "network",
            Self::Filesystem => "filesystem",
            Self::Native => "native",
            Self::DynamicImport => "dynamic import",
            Self::Serialization => "serialization",
            Self::Introspection => "introspection",
            Self::Concurrency => "concurrency",
            Self::Output => "output",
        }
    }

    const fn why(self) -> &'static str {
        match self {
            Self::Process => "it starts or signals a process, and the host owns the process group",
            Self::Network => {
                "it opens a socket, and the sandbox's network mode is decided before the process starts"
            }
            Self::Filesystem => "it opens, walks or maps a path the host never sees",
            Self::Native => "it loads machine code, which can call anything without naming it",
            Self::DynamicImport => {
                "it computes a module name at run time, so the decision is not made"
            }
            Self::Serialization => "loading it runs code, which is execution under another name",
            Self::Introspection => {
                "it reaches the interpreter's own objects and can undo the guards"
            }
            Self::Concurrency => "it starts a thread or a loop the interrupt cannot stop",
            Self::Output => "it writes bytes to stdout, and output is a typed display fact",
        }
    }

    const fn alternative(self) -> &'static str {
        let _ = self;
        "declare `pure = false` and the permissions the module needs, so it runs in a worker"
    }
}

/// The runtime's blocked modules, by category.
///
/// `python/replen_runtime/policy/imports.py` is the source. `blocked_table_matches_the_runtime`
/// reads that file and refuses a name that appears on one side and not the
/// other, in either direction.
const BLOCKED: &[(&str, Category)] = &[
    ("subprocess", Category::Process),
    ("multiprocessing", Category::Process),
    ("signal", Category::Process),
    ("atexit", Category::Process),
    ("resource", Category::Process),
    ("faulthandler", Category::Process),
    ("webbrowser", Category::Process),
    ("pty", Category::Process),
    ("os", Category::Filesystem),
    ("posix", Category::Filesystem),
    ("nt", Category::Filesystem),
    ("io", Category::Filesystem),
    ("pathlib", Category::Filesystem),
    ("shutil", Category::Filesystem),
    ("tempfile", Category::Filesystem),
    ("glob", Category::Filesystem),
    ("fileinput", Category::Filesystem),
    ("linecache", Category::Filesystem),
    ("mmap", Category::Filesystem),
    ("sqlite3", Category::Filesystem),
    ("dbm", Category::Filesystem),
    ("sysconfig", Category::Filesystem),
    ("tty", Category::Filesystem),
    ("termios", Category::Filesystem),
    ("fcntl", Category::Filesystem),
    ("select", Category::Filesystem),
    ("selectors", Category::Filesystem),
    ("socket", Category::Network),
    ("ssl", Category::Network),
    ("http", Category::Network),
    ("urllib", Category::Network),
    ("ftplib", Category::Network),
    ("smtplib", Category::Network),
    ("xmlrpc", Category::Network),
    ("ctypes", Category::Native),
    ("_ctypes", Category::Native),
    ("importlib", Category::DynamicImport),
    ("runpy", Category::DynamicImport),
    ("pkgutil", Category::DynamicImport),
    ("zipimport", Category::DynamicImport),
    ("modulefinder", Category::DynamicImport),
    ("site", Category::DynamicImport),
    ("unittest", Category::DynamicImport),
    ("doctest", Category::DynamicImport),
    ("pickle", Category::Serialization),
    ("_pickle", Category::Serialization),
    ("marshal", Category::Serialization),
    ("shelve", Category::Serialization),
    ("dill", Category::Serialization),
    ("pickletools", Category::Serialization),
    ("pprint", Category::Output),
    ("sys", Category::Introspection),
    ("builtins", Category::Introspection),
    ("inspect", Category::Introspection),
    ("gc", Category::Introspection),
    ("types", Category::Introspection),
    ("operator", Category::Introspection),
    ("dis", Category::Introspection),
    ("ast", Category::Introspection),
    ("code", Category::Introspection),
    ("codeop", Category::Introspection),
    ("pdb", Category::Introspection),
    ("trace", Category::Introspection),
    ("tracemalloc", Category::Introspection),
    ("symtable", Category::Introspection),
    ("tokenize", Category::Introspection),
    ("pyclbr", Category::Introspection),
    ("platform", Category::Introspection),
    ("getpass", Category::Introspection),
    ("pwd", Category::Introspection),
    ("grp", Category::Introspection),
    ("threading", Category::Concurrency),
    ("_thread", Category::Concurrency),
    ("concurrent", Category::Concurrency),
    ("asyncio", Category::Concurrency),
];

/// One filesystem grant, with a path the host can hand to a sandbox profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Permission {
    path: PathBuf,
    access: Access,
}

impl Permission {
    /// The absolute path the grant covers.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Whether the grant allows reading or writing.
    #[must_use]
    pub const fn access(&self) -> Access {
        self.access
    }
}

impl fmt::Display for Permission {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.access.as_str(), self.path.display())
    }
}

/// Whether a host permission is allowed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HostPermission {
    /// The permission is allowed.
    Allowed,
    /// The permission is denied.
    Denied,
}

impl From<bool> for HostPermission {
    fn from(value: bool) -> Self {
        if value { Self::Allowed } else { Self::Denied }
    }
}

/// A set of permissions, in the shape a sandbox profile is built from.
///
/// The skill's declaration is one set and the caller's profile is another;
/// [`PermissionSet::intersect`] is the only operation that combines them and
/// it can only narrow. There is no union and no builder that adds the two.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PermissionSet {
    filesystem: Vec<Permission>,
    network: bool,
    subprocess: bool,
    ui: Vec<String>,
}

impl PermissionSet {
    /// A set that allows nothing.
    #[must_use]
    pub fn empty() -> Self {
        Self::default()
    }

    /// Add a read grant.
    #[must_use]
    pub fn read(mut self, path: impl Into<PathBuf>) -> Self {
        self.grant(Permission {
            path: path.into(),
            access: Access::Read,
        });
        self
    }

    /// Add a write grant, which implies read.
    #[must_use]
    pub fn write(mut self, path: impl Into<PathBuf>) -> Self {
        self.grant(Permission {
            path: path.into(),
            access: Access::Write,
        });
        self
    }

    /// Set whether the set allows a socket.
    #[must_use]
    pub const fn with_network(mut self, access: HostPermission) -> Self {
        self.network = matches!(access, HostPermission::Allowed);
        self
    }

    /// Set whether the set allows executing a program the skill names.
    #[must_use]
    pub const fn with_subprocess(mut self, access: HostPermission) -> Self {
        self.subprocess = matches!(access, HostPermission::Allowed);
        self
    }

    /// Add the application targets the set may inject input into.
    #[must_use]
    pub fn with_ui(mut self, apps: impl IntoIterator<Item = String>) -> Self {
        for app in apps {
            if !self.ui.contains(&app) {
                self.ui.push(app);
            }
        }
        self
    }

    /// The filesystem grants, in declaration order.
    #[must_use]
    pub fn filesystem(&self) -> &[Permission] {
        &self.filesystem
    }

    /// Whether the set allows a socket.
    #[must_use]
    pub const fn network(&self) -> bool {
        self.network
    }

    /// Whether the set allows executing a program.
    #[must_use]
    pub const fn subprocess(&self) -> bool {
        self.subprocess
    }

    /// The application targets the set allows input injection into.
    #[must_use]
    pub fn ui(&self) -> &[String] {
        &self.ui
    }

    /// Whether the set allows injecting input into `app`.
    #[must_use]
    pub fn drives(&self, app: &str) -> bool {
        self.ui.iter().any(|target| target == app)
    }

    /// Whether the set allows nothing at all.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.filesystem.is_empty() && !self.network && !self.subprocess && self.ui.is_empty()
    }

    /// Read one skill's `[permissions]`, resolving every path against `root`.
    ///
    /// A grant is written relative to the workspace, or as an absolute path.
    /// A trailing `/**` is a directory prefix and is kept as its directory; any
    /// other glob character is refused, because a sandbox profile cannot
    /// express it and silently dropping the grant would be a permission the
    /// skill declared and did not get without a reason.
    ///
    /// Every path is canonicalized when it exists. The sandbox profile resolves
    /// symlinks before it grants anything, so a declaration that is a link out
    /// of the workspace must be met as the file it reaches, not as the name the
    /// skill wrote.
    ///
    /// # Errors
    ///
    /// [`PermissionError`] for an empty grant, a glob, a path that climbs out
    /// of the workspace with `..`, or a path that exists and cannot be
    /// canonicalized.
    pub fn from_skill(permissions: &Permissions, root: &Path) -> Result<Self, PermissionError> {
        let mut set = Self::empty()
            .with_network(HostPermission::from(permissions.network()))
            .with_subprocess(HostPermission::from(permissions.subprocess()))
            .with_ui(permissions.ui().iter().map(|grant| grant.app().to_owned()));
        for grant in permissions.filesystem() {
            let path = declared_path(grant, root)?;
            set.grant(Permission {
                path: canonical_path(&path)?,
                access: grant.access(),
            });
        }
        Ok(set)
    }

    /// Meet this declaration with the caller's permissions.
    ///
    /// Every grant the result holds is a grant the caller holds at least as
    /// widely and with at least the same access. A declaration that is not
    /// covered is removed and named in [`EffectivePermissions::narrowings`],
    /// never widened and never silently dropped.
    ///
    /// Both sides are canonicalized before they are compared: two paths that
    /// look nested as text can resolve to different files when one is a
    /// symlink, and the sandbox grants the resolved file.
    ///
    /// # Errors
    ///
    /// [`PermissionError::Canonical`] when a grant exists and cannot be
    /// resolved. A path that does not exist has no symlink to follow and is
    /// kept lexical; the profile refuses it at grant time.
    pub fn intersect(&self, caller: &Self) -> Result<EffectivePermissions, PermissionError> {
        let declared = self.canonical()?;
        let caller = caller.canonical()?;
        let mut granted = Self::empty()
            .with_network(HostPermission::from(declared.network && caller.network))
            .with_subprocess(HostPermission::from(
                declared.subprocess && caller.subprocess,
            ))
            .with_ui(
                declared
                    .ui
                    .iter()
                    .filter(|app| caller.ui.contains(app))
                    .cloned(),
            );
        let mut narrowings = Vec::new();
        for declaration in &declared.filesystem {
            let mut covered = false;
            let mut fully_covered = false;
            let mut reason: Option<String> = None;
            for allowed in &caller.filesystem {
                let Some(path) = meet(&declaration.path, &allowed.path) else {
                    continue;
                };
                let access = narrower(declaration.access, allowed.access);
                granted.grant(Permission {
                    path: path.clone(),
                    access,
                });
                covered = true;
                if access == declaration.access && path == declaration.path {
                    fully_covered = true;
                } else if reason.is_none() {
                    reason = Some(format!(
                        "the caller holds {} on {}; the skill declared {} on {}",
                        allowed.access.as_str(),
                        allowed.path.display(),
                        declaration.access.as_str(),
                        declaration.path.display()
                    ));
                }
            }
            if !covered {
                push_narrowing(
                    &mut narrowings,
                    declaration.to_string(),
                    "no grant the caller holds covers it".to_owned(),
                );
            } else if !fully_covered {
                push_narrowing(
                    &mut narrowings,
                    declaration.to_string(),
                    reason.unwrap_or_else(|| "the caller's meet is narrower".to_owned()),
                );
            }
        }
        if declared.network && !caller.network {
            push_narrowing(
                &mut narrowings,
                "network".to_owned(),
                "the caller holds no network permission".to_owned(),
            );
        }
        if declared.subprocess && !caller.subprocess {
            push_narrowing(
                &mut narrowings,
                "subprocess".to_owned(),
                "the caller holds no subprocess permission".to_owned(),
            );
        }
        for app in &declared.ui {
            if !caller.ui.contains(app) {
                push_narrowing(
                    &mut narrowings,
                    format!("inject:{app}"),
                    format!("the caller holds no ui.inject permission for `{app}`"),
                );
            }
        }
        Ok(EffectivePermissions {
            granted,
            narrowings: bounded(narrowings),
        })
    }

    /// Whether every grant this set holds is also held, at least as widely, by
    /// `caller`.
    ///
    /// This is the property a worker host asserts before it starts a process.
    /// Both sides are canonicalized, so a symlink cannot pass as a narrower
    /// path than the file it reaches.
    ///
    /// # Errors
    ///
    /// [`PermissionError::Canonical`] when a grant exists and cannot be
    /// resolved.
    pub fn is_subset_of(&self, caller: &Self) -> Result<bool, PermissionError> {
        let declared = self.canonical()?;
        let caller = caller.canonical()?;
        if declared.network && !caller.network {
            return Ok(false);
        }
        if declared.subprocess && !caller.subprocess {
            return Ok(false);
        }
        if declared.ui.iter().any(|app| !caller.ui.contains(app)) {
            return Ok(false);
        }
        Ok(declared
            .filesystem
            .iter()
            .all(|grant| caller.covers_grant(grant)))
    }

    /// Whether this set holds one grant, at least as widely.
    #[must_use]
    pub fn covers_grant(&self, grant: &Permission) -> bool {
        self.filesystem.iter().any(|allowed| {
            grant.path.starts_with(&allowed.path) && covers(allowed.access, grant.access)
        })
    }

    /// The same set with every existing path resolved.
    fn canonical(&self) -> Result<Self, PermissionError> {
        let mut set = Self::empty()
            .with_network(HostPermission::from(self.network))
            .with_subprocess(HostPermission::from(self.subprocess))
            .with_ui(self.ui.iter().cloned());
        for grant in &self.filesystem {
            set.grant(Permission {
                path: canonical_path(&grant.path)?,
                access: grant.access,
            });
        }
        Ok(set)
    }

    /// Add one grant, keeping the first spelling of a duplicate.
    fn grant(&mut self, permission: Permission) {
        if !self.filesystem.contains(&permission) {
            self.filesystem.push(permission);
        }
    }
}

/// The most narrowings one result lists before it names the remainder.
///
/// One declared grant produces at most one entry, but a skill can declare many
/// grants. The list travels inside the `skill.call` result, and the bridge
/// refuses a frame past 16,384 characters; a bound keeps a large declaration
/// from turning a successful call into `internal.unexpected`.
const MAX_NARROWINGS: usize = 32;

/// Add one narrowing, once per subject.
fn push_narrowing(narrowings: &mut Vec<Narrowing>, subject: String, reason: String) {
    if narrowings
        .iter()
        .any(|narrowing| narrowing.subject == subject)
    {
        return;
    }
    narrowings.push(Narrowing { subject, reason });
}

/// Bound the list, naming how many entries were omitted.
fn bounded(mut narrowings: Vec<Narrowing>) -> Vec<Narrowing> {
    if narrowings.len() <= MAX_NARROWINGS {
        return narrowings;
    }
    let omitted = narrowings.len() - MAX_NARROWINGS;
    narrowings.truncate(MAX_NARROWINGS);
    narrowings.push(Narrowing {
        subject: "truncated".to_owned(),
        reason: format!("{omitted} more narrowed declarations are not listed"),
    });
    narrowings
}

/// The result of meeting a skill's declaration with the caller's permissions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectivePermissions {
    granted: PermissionSet,
    narrowings: Vec<Narrowing>,
}

impl EffectivePermissions {
    /// What the worker is actually allowed.
    #[must_use]
    pub const fn granted(&self) -> &PermissionSet {
        &self.granted
    }

    /// Whether the effective set allows injecting input into `app`.
    #[must_use]
    pub fn drives(&self, app: &str) -> bool {
        self.granted.drives(app)
    }

    /// Every declared permission that was reduced or removed, at most one per
    /// subject, with a named `truncated` entry when the list was bounded.
    #[must_use]
    pub fn narrowings(&self) -> &[Narrowing] {
        &self.narrowings
    }
}

/// One declared permission the caller did not hold as written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Narrowing {
    subject: String,
    reason: String,
}

impl Narrowing {
    /// The declaration that was narrowed: `read:.`, `network`, `subprocess`.
    #[must_use]
    pub fn subject(&self) -> &str {
        &self.subject
    }

    /// Why it was narrowed.
    #[must_use]
    pub fn reason(&self) -> &str {
        &self.reason
    }
}

impl fmt::Display for Narrowing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.subject, self.reason)
    }
}

/// Why a declared permission could not become a path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PermissionError {
    /// The grant names no path.
    Empty {
        /// The text that was refused.
        text: String,
    },
    /// The grant uses a glob a sandbox profile cannot express.
    Glob {
        /// The text that was refused.
        text: String,
    },
    /// The grant climbs out of the workspace with `..`.
    ParentEscape {
        /// The text that was refused.
        text: String,
    },
    /// The grant exists but its path cannot be resolved.
    Canonical {
        /// The path that could not be resolved.
        path: PathBuf,
        /// The operating system's reason.
        reason: String,
    },
}

impl fmt::Display for PermissionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty { text } => write!(f, "`{text}` names no path"),
            Self::Glob { text } => write!(
                f,
                "`{text}` is a glob a sandbox profile cannot express; a grant names a directory"
            ),
            Self::ParentEscape { text } => {
                write!(f, "`{text}` climbs out of the workspace with `..`")
            }
            Self::Canonical { path, reason } => {
                write!(f, "{} could not be resolved: {reason}", path.display())
            }
        }
    }
}

/// Resolve one path when it exists; a missing path has no symlink to follow.
fn canonical_path(path: &Path) -> Result<PathBuf, PermissionError> {
    match path.canonicalize() {
        Ok(canonical) => Ok(canonical),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(normalize(path)),
        Err(error) => Err(PermissionError::Canonical {
            path: path.to_path_buf(),
            reason: error.to_string(),
        }),
    }
}

impl std::error::Error for PermissionError {}

/// Turn one declared grant into an absolute, lexical path.
fn declared_path(grant: &Grant, root: &Path) -> Result<PathBuf, PermissionError> {
    let text = grant.path();
    let text = text.strip_suffix("/**").unwrap_or(text);
    if text.is_empty() {
        return Err(PermissionError::Empty {
            text: grant.path().to_owned(),
        });
    }
    if text.contains(['*', '?', '[']) {
        return Err(PermissionError::Glob {
            text: grant.path().to_owned(),
        });
    }
    let written = Path::new(text);
    if written
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(PermissionError::ParentEscape {
            text: grant.path().to_owned(),
        });
    }
    let joined = if written.is_absolute() {
        written.to_path_buf()
    } else {
        root.join(written)
    };
    Ok(normalize(&joined))
}

/// Drop `.` components; `..` was refused before this is called.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// The narrower of two grants' paths, when one contains the other.
fn meet(declared: &Path, allowed: &Path) -> Option<PathBuf> {
    if declared.starts_with(allowed) {
        Some(declared.to_path_buf())
    } else if allowed.starts_with(declared) {
        Some(allowed.to_path_buf())
    } else {
        None
    }
}

/// The lower of two accesses.
fn narrower(declared: Access, allowed: Access) -> Access {
    if declared == Access::Write && allowed == Access::Write {
        Access::Write
    } else {
        Access::Read
    }
}

/// Whether `allowed` is at least as strong as `needed`.
const fn covers(allowed: Access, needed: Access) -> bool {
    matches!(
        (allowed, needed),
        (Access::Write, _) | (Access::Read, Access::Read)
    )
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use crate::replen_testkit::TempDir;

    use super::*;
    use crate::replen_skills::manifest;
    use crate::replen_skills::schema::Layer;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A Python 3.14 interpreter, which the runtime's syntax needs.
    ///
    /// `REPLEN_PYTHON` names one exactly; otherwise the system path is preferred
    /// over whatever an interactive shell's `PATH` resolves first, because a
    /// runner that carries a 3.13 shadow would refuse the runtime's own source.
    fn python() -> PathBuf {
        if let Some(named) = std::env::var_os("REPLEN_PYTHON") {
            return PathBuf::from(named);
        }
        for candidate in [Path::new("/usr/bin/python3"), Path::new("python3")] {
            let modern = Command::new(candidate)
                .arg("-c")
                .arg("import sys; raise SystemExit(0 if sys.version_info >= (3, 14) else 1)")
                .status();
            if modern.is_ok_and(|status| status.success()) {
                return candidate.to_path_buf();
            }
        }
        PathBuf::from("python3")
    }

    /// The first quoted string in one source line.
    fn quoted(text: &str) -> Option<String> {
        let text = text.strip_prefix('"')?;
        let end = text.find('"')?;
        Some(text[..end].to_owned())
    }

    #[derive(Clone, Copy)]
    enum PurityMode {
        Pure,
        Worker,
    }

    /// Write a skill fixture and parse it.
    fn skill(
        root: &Path,
        name: &str,
        pure: PurityMode,
        permissions: &str,
        source: &str,
    ) -> Result<Skill, Box<dyn std::error::Error>> {
        let pure = matches!(pure, PurityMode::Pure);
        let directory = root.join(name);
        fs::create_dir_all(&directory)?;
        let mut manifest = format!(
            "[skill]\n\
             name = \"{name}\"\n\
             version = \"0.1.0\"\n\
             description = \"Exercise one worker property.\"\n\
             category = \"test\"\n\
             visibility = \"internal\"\n\
             activation = \"manual\"\n\
             instructions = \"Call the tool with one object.\"\n\
             \n\
             [python]\n\
             module = \"{module}\"\n\
             pure = {pure}\n\
             \n\
             [tools.run]\n\
             entry = \"{module}:run\"\n\
             description = \"Return the arguments.\"\n",
            module = name.replace('-', "_"),
        );
        if !permissions.is_empty() {
            manifest.push_str("\n[permissions]\n");
            manifest.push_str(permissions);
            manifest.push('\n');
        }
        fs::write(directory.join("SKILL.toml"), manifest)?;
        fs::write(
            directory.join(format!("{}.py", name.replace('-', "_"))),
            source,
        )?;
        Ok(manifest::parse(
            &directory.join("SKILL.toml"),
            Layer::Global,
        )?)
    }

    #[test]
    fn worker_purity_refuses_a_blocked_import_with_its_reason() -> TestResult {
        let root = TempDir::new("worker-purity-blocked")?;
        let skill = skill(
            &root,
            "blocked-import",
            PurityMode::Pure,
            "",
            "import os\n\n\ndef run(args):\n    return {\"cwd\": os.getcwd()}\n",
        )?;
        let purity = classify(&skill)?;
        let blocked = purity.blocked();
        assert_eq!(blocked.len(), 1, "{purity:?}");
        assert_eq!(blocked[0].module(), "os");
        assert_eq!(blocked[0].category(), "filesystem");
        assert!(blocked[0].file().ends_with("blocked_import.py"));
        assert_eq!(blocked[0].line(), 1);
        assert!(blocked[0].to_string().contains("worker"), "{blocked:?}");
        assert!(!purity.is_pure());
        Ok(())
    }

    #[test]
    fn worker_purity_ignores_an_import_a_function_defers() -> TestResult {
        let root = TempDir::new("worker-purity-deferred")?;
        let skill = skill(
            &root,
            "deferred-import",
            PurityMode::Pure,
            "",
            "import json\n\n\ndef run(args):\n    import os\n    return json.dumps(args)\n",
        )?;
        let purity = classify(&skill)?;
        assert_eq!(purity, Purity::Pure);
        Ok(())
    }

    #[test]
    fn worker_purity_reads_a_helper_the_declared_module_imports() -> TestResult {
        let root = TempDir::new("worker-purity-helper")?;
        let described = skill(
            &root,
            "helper-import",
            PurityMode::Pure,
            "",
            "import helper\n\n\ndef run(args):\n    return helper.value(args)\n",
        )?;
        fs::write(
            described.directory().join("helper.py"),
            "import socket\n\n\ndef value(args):\n    return args\n",
        )?;
        let purity = classify(&described)?;
        let blocked = purity.blocked();
        assert_eq!(blocked.len(), 1, "{purity:?}");
        assert_eq!(blocked[0].module(), "socket");
        assert_eq!(blocked[0].category(), "network");
        Ok(())
    }

    #[test]
    fn worker_purity_a_non_pure_declaration_is_a_worker_without_a_scan() -> TestResult {
        let root = TempDir::new("worker-purity-declared")?;
        let described = skill(
            &root,
            "declared-worker",
            PurityMode::Worker,
            "filesystem = [\"read:.\"]",
            "import os\n\n\ndef run(args):\n    return {\"cwd\": os.getcwd()}\n",
        )?;
        assert_eq!(classify(&described)?, Purity::Worker);
        Ok(())
    }

    #[test]
    fn worker_purity_and_the_runtime_table_agree_on_every_blocked_module() -> TestResult {
        // One table, two languages. The Python table is the policy the cell
        // runs; this copy is what the host reads before it imports anything.
        // A name on one side and not the other is either a hole here or a
        // refusal there, so the two are compared as sets.
        let path = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-skills"))
            .join("../../python/replen_runtime/policy/imports.py");
        let source = fs::read_to_string(&path)
            .map_err(|error| format!("read {}: {error}", path.display()))?;
        let marker = "BLOCKED: dict[str, Blocked] = {";
        let start = source
            .find(marker)
            .ok_or("BLOCKED is not in the runtime's import policy")?;
        let body = &source[start + marker.len()..];
        let end = body.find("\n}\n").ok_or("BLOCKED has no closing brace")?;
        let mut runtime: Vec<(String, String)> = Vec::new();
        let mut lines = body[..end].lines().map(str::trim);
        while let Some(line) = lines.next() {
            let Some(rest) = line.strip_prefix('"') else {
                continue;
            };
            let Some((name, after)) = rest.split_once("\": Blocked(") else {
                continue;
            };
            let after = after.trim();
            let category = if let Some(category) = quoted(after) {
                category
            } else {
                let mut found = None;
                for next in lines.by_ref() {
                    if next.is_empty() {
                        continue;
                    }
                    found = quoted(next);
                    break;
                }
                found.ok_or_else(|| format!("{name} has no category"))?
            };
            runtime.push((name.to_owned(), category));
        }
        runtime.sort();
        let mut declared: Vec<(String, String)> = BLOCKED
            .iter()
            .map(|(name, category)| ((*name).to_owned(), category.as_str().to_owned()))
            .collect();
        declared.sort();
        assert_eq!(
            declared, runtime,
            "the Rust blocked table and python/replen_runtime/policy/imports.py disagree"
        );
        Ok(())
    }

    #[test]
    fn worker_permissions_are_a_subset_of_the_callers() -> TestResult {
        let root = Path::new("/workspace");
        let caller = PermissionSet::empty()
            .read(root)
            .with_subprocess(crate::replen_skills::HostPermission::Allowed);
        let declared = PermissionSet::empty()
            .read(root)
            .write(root.join("out"))
            .with_network(crate::replen_skills::HostPermission::Allowed)
            .with_subprocess(crate::replen_skills::HostPermission::Allowed);
        let effective = declared.intersect(&caller)?;
        let granted = effective.granted();

        assert!(granted.is_subset_of(&caller)?, "{granted:?}");
        // The write declaration survives as a *read* of the same path: the
        // caller holds read on the parent, so the meet is narrower in both
        // directions and still nothing the caller does not hold.
        assert_eq!(granted.filesystem().len(), 2, "{granted:?}");
        assert_eq!(granted.filesystem()[0].path(), root);
        assert_eq!(granted.filesystem()[0].access(), Access::Read);
        assert_eq!(granted.filesystem()[1].path(), root.join("out"));
        assert_eq!(granted.filesystem()[1].access(), Access::Read);
        assert!(!granted.network());
        assert!(granted.subprocess());
        assert!(
            effective
                .narrowings()
                .iter()
                .any(|narrowing| narrowing.subject() == "network")
        );
        assert!(
            effective
                .narrowings()
                .iter()
                .any(|narrowing| narrowing.subject().starts_with("write:"))
        );
        Ok(())
    }

    #[test]
    fn worker_one_narrowing_per_declared_grant() -> TestResult {
        // A declared directory met with many concrete caller files used to
        // push one narrowing per file. The model reads one entry per grant.
        let mut caller = PermissionSet::empty();
        for index in 0..1000 {
            caller = caller.read(format!("/workspace/file-{index:04}"));
        }
        let declared = PermissionSet::empty().read("/workspace");
        let effective = declared.intersect(&caller)?;
        assert_eq!(effective.granted().filesystem().len(), 1000);
        assert_eq!(
            effective.narrowings().len(),
            1,
            "{:?}",
            effective.narrowings()
        );
        assert_eq!(effective.narrowings()[0].subject(), "read:/workspace");
        Ok(())
    }

    #[test]
    fn worker_narrowings_are_bounded_with_a_named_entry() -> TestResult {
        let mut declared = PermissionSet::empty();
        for index in 0..(MAX_NARROWINGS + 8) {
            declared = declared.read(format!("/workspace/missing-{index}"));
        }
        let effective = declared.intersect(&PermissionSet::empty())?;
        assert_eq!(effective.narrowings().len(), MAX_NARROWINGS + 1);
        let last = &effective.narrowings()[MAX_NARROWINGS];
        assert_eq!(last.subject(), "truncated");
        assert!(last.reason().contains("more narrowed"), "{last}");
        Ok(())
    }

    #[test]
    fn worker_a_declared_symlink_cannot_reach_outside_the_caller() -> TestResult {
        use std::os::unix::fs::symlink;

        let root = TempDir::new("worker-symlink")?;
        let workspace = root.join("workspace");
        let outside = TempDir::new("worker-symlink-outside")?;
        fs::create_dir_all(&workspace)?;
        let secret = outside.path().join("secret.txt");
        fs::write(&secret, "the secret")?;
        symlink(&secret, workspace.join("data"))?;
        let described = skill(
            &root,
            "symlink-read",
            PurityMode::Worker,
            "filesystem = [\"read:data\"]",
            "def run(args):\n    return args\n",
        )?;
        let declared = PermissionSet::from_skill(described.permissions(), &workspace)?;
        let secret = secret.canonicalize()?;
        assert_eq!(declared.filesystem()[0].path(), secret);

        let caller = PermissionSet::empty().read(workspace.canonicalize()?);
        let effective = declared.intersect(&caller)?;
        // The declared name is `data`, inside the caller's grant, but the file
        // it reaches is outside: the canonical meet removes it, and the
        // declaration is not a subset the host may start a profile from.
        assert!(effective.granted().filesystem().is_empty(), "{effective:?}");
        assert!(effective.granted().is_subset_of(&caller)?);
        assert!(!declared.is_subset_of(&caller)?);
        assert!(!effective.granted().covers_grant(&declared.filesystem()[0]));
        assert!(
            effective
                .narrowings()
                .iter()
                .any(|narrowing| narrowing.reason().contains("no grant")),
            "{effective:?}"
        );
        Ok(())
    }

    #[test]
    fn worker_permission_grants_come_from_the_manifest_relative_to_the_workspace() -> TestResult {
        let root = TempDir::new("worker-permissions")?;
        let workspace = root.join("workspace");
        fs::create_dir_all(workspace.join("crates"))?;
        let described = skill(
            &root,
            "declared-permissions",
            PurityMode::Worker,
            "filesystem = [\"read:.\", \"write:crates/**\"]\nnetwork = true\nsubprocess = false",
            "def run(args):\n    return args\n",
        )?;
        let set = PermissionSet::from_skill(described.permissions(), &workspace)?;

        assert_eq!(set.filesystem().len(), 2, "{set:?}");
        let workspace = workspace.canonicalize()?;
        assert_eq!(set.filesystem()[0].path(), workspace);
        assert_eq!(set.filesystem()[1].path(), workspace.join("crates"));
        assert_eq!(set.filesystem()[1].access(), Access::Write);
        assert!(set.network());
        assert!(!set.subprocess());
        Ok(())
    }

    #[test]
    fn worker_glob_is_refused_rather_than_silently_dropped() -> TestResult {
        let root = TempDir::new("worker-glob")?;
        let described = skill(
            &root,
            "glob-permission",
            PurityMode::Worker,
            "filesystem = [\"read:src/*.rs\"]",
            "def run(args):\n    return args\n",
        )?;
        let error = PermissionSet::from_skill(described.permissions(), root.path())
            .err()
            .ok_or("a glob must be refused")?;
        assert!(matches!(error, PermissionError::Glob { .. }), "{error}");
        Ok(())
    }

    #[test]
    fn pure_skill_importable() -> TestResult {
        // The classifier alone would only prove that this crate agrees with
        // itself. The second half imports the module through the runtime's own
        // `skill_paths.install`, so the claim is that a module the classifier
        // calls pure is a module the REPL can actually import.
        let root = TempDir::new("worker-pure-import")?;
        let described = skill(
            &root,
            "pure-import",
            PurityMode::Pure,
            "",
            "import json\n\n\ndef run(args):\n    return {\"paths\": json.loads(json.dumps(args.get(\"paths\", [])))}\n",
        )?;
        assert_eq!(classify(&described)?, Purity::Pure);

        let run = root.join("run");
        fs::create_dir_all(&run)?;
        let runtime = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-skills"))
            .join("../../python");
        let skills = format!(
            "[{{\"name\":\"pure-import\",\"paths\":[\"{}\"]}}]",
            described.directory().display()
        );
        let python = python();
        let script = "import json\n\
                      from replen_runtime import skill_paths\n\
                      skill_paths.install()\n\
                      import pure_import\n\
                      print(json.dumps(pure_import.run({\"paths\": [\"crates/x/src/lib.rs\"]})))\n";
        let output = Command::new(python)
            .arg("-P")
            .arg("-c")
            .arg(script)
            .current_dir(&run)
            .env("PYTHONPATH", &runtime)
            .env("REPLEN_SKILLS", skills)
            .output()?;
        assert!(
            output.status.success(),
            "the pure module did not import:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains("crates/x/src/lib.rs"), "{stdout}");
        Ok(())
    }
}
