//! Resources, and the normalization that makes them matchable.
//!
//! A resource is *what* an action is asked about. Two calls here touch the
//! filesystem, and both are about the same thing: the value a rule decides has
//! to be the value the caller acts on.
//!
//! [`PathResource::normalize`] resolves a path to its canonical form, or a
//! symlink pointing out of the workspace reads as contained while it is not.
//! The function is pure given its root: it takes the root as a parameter, it
//! never reads the clock, it never reads the environment, and the only
//! filesystem calls it makes are `symlink_metadata` and `read_link`, on the
//! components of the path, to resolve each symlink in turn. The same root and
//! the same tree yield the same resource, twice.
//!
//! [`PathResource::require_single_name`] is the second call, and it is separate
//! on purpose: a path rule matches a **name**, and a hardlink is a second name
//! for the same inode that no resolver can see in the name it was given. A
//! caller that is about to read or to write the bytes applies it after its rule
//! has allowed the name, so a name the policy denies still reports the rule. It
//! reads one `metadata` and nothing else, and it is not part of normalization: a
//! path that does not exist still normalizes (a create), and a directory's link
//! count says nothing about a second name.
//!
//! # The one invariant worth knowing
//!
//! A [`Resource::Path`] always lies inside its root, and the root is always
//! absolute. Neither can be constructed otherwise: [`PathResource::normalize`]
//! refuses an escape, and [`canonical_root`] refuses a relative root, so the
//! claim holds for every caller rather than for the ones that remember. That is
//! why patterns are written relative to the workspace root (`src/**`,
//! `.git/config`) and why they mean the same thing on every machine.
//!
//! Both refusals are the same failure seen twice. A path that reads as contained
//! while it is not is the symlink case; a root that reads as the workspace while
//! it is `/` is the relative-root case, and the empty string is the worst of
//! them, because it puts the whole filesystem inside.

use core::fmt;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::action::Action;
use crate::error::PermissionError;

/// What kind of resource an action is checked with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ResourceKind {
    /// A filesystem path, resolved against the workspace root.
    Path,
    /// An executable and its argv.
    Command,
    /// A scheme, host, port and path.
    Network,
    /// An MCP server and tool.
    Mcp,
    /// A name: a skill, a plan, an agent, a secret, a budget, a kernel.
    Name,
}

impl ResourceKind {
    /// The word a refusal uses.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            ResourceKind::Path => "path",
            ResourceKind::Command => "command",
            ResourceKind::Network => "network",
            ResourceKind::Mcp => "mcp",
            ResourceKind::Name => "name",
        }
    }
}

impl fmt::Display for ResourceKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A filesystem path, canonical and inside its root.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct PathResource {
    absolute: PathBuf,
    relative: String,
}

impl PathResource {
    /// Normalize `spec` against `root`.
    ///
    /// The rules, in order, and each one is a refusal rather than a repair:
    ///
    /// 1. an empty path is invalid;
    /// 2. a NUL byte is invalid;
    /// 3. a `..` component the *caller wrote* is invalid, even when it would
    ///    stay inside the root;
    /// 4. the path is joined to the root when it is relative;
    /// 5. every component is walked from `/`, and a symlink is resolved by
    ///    reading its target and splicing it into the walk, whether or not the
    ///    target exists;
    /// 6. the resolved path must be the root or under it.
    ///
    /// Rule 5 is why a symlink that points out of the workspace is refused: the
    /// containment check is made after resolution, never before, and it is made
    /// on a path whose symlinks have all been followed. A dangling link is the
    /// case that made the earlier version wrong: `evil -> /outside/newfile`
    /// where `newfile` does not exist cannot be canonicalized, so treating it as
    /// a lexical name would hand back `workspace/evil` - contained by spelling,
    /// an escape by behaviour. Resolution reads the link's target instead, so the
    /// answer is `/outside/newfile`, which is outside the root and refused.
    ///
    /// # The root is used, never derived
    ///
    /// `root` is taken as the answer, not as an input to a second derivation.
    /// [`canonical_root`] is what validates a root, and it runs once, in
    /// [`Broker::new`](crate::Broker::new). Re-deriving it here is what let a
    /// root that was replaced by a symlink after construction rebind
    /// containment: the resource resolved through the new link while `root()`
    /// still named the old path, so a read of `/etc/passwd` was allowed by a
    /// broker whose root was a directory under `/tmp`.
    ///
    /// `normalize` is public and reachable without a broker, so it still refuses
    /// a relative root: a caller that passes `.` or the empty string would
    /// otherwise resolve against the process's working directory or `/` and make
    /// the whole machine "contained". What it does not do is check that the root
    /// exists - that is [`canonical_root`]'s job, and doing it twice is how the
    /// two got to disagree.
    ///
    /// # Errors
    ///
    /// Returns [`PermissionError::EmptyResource`] for an empty `spec`,
    /// [`PermissionError::NulByte`] for one with a NUL,
    /// [`PermissionError::RelativeRoot`] for a relative `root`,
    /// [`PermissionError::ParentEscape`] for a `..` the caller wrote,
    /// [`PermissionError::EscapesRoot`] when the resolved path is outside the
    /// root, and [`PermissionError::Unresolvable`] for a symlink cycle or an
    /// unreadable link.
    pub fn normalize(spec: &str, root: &Path) -> Result<PathResource, PermissionError> {
        if spec.is_empty() {
            return Err(PermissionError::EmptyResource);
        }
        if spec.contains('\0') {
            return Err(PermissionError::NulByte);
        }
        if !root.is_absolute() {
            return Err(PermissionError::RelativeRoot {
                root: root.to_path_buf(),
            });
        }
        let written = Path::new(spec);
        for component in written.components() {
            if matches!(component, Component::ParentDir) {
                return Err(PermissionError::ParentEscape {
                    path: spec.to_owned(),
                });
            }
        }
        let joined = if written.is_absolute() {
            written.to_path_buf()
        } else {
            root.join(written)
        };
        let canonical = resolve_path(&joined).map_err(resolve_error)?;
        let Ok(relative) = canonical.strip_prefix(root) else {
            return Err(PermissionError::EscapesRoot {
                path: joined,
                root: root.to_path_buf(),
            });
        };
        Ok(PathResource {
            relative: relative.to_string_lossy().into_owned(),
            absolute: canonical,
        })
    }

    /// The canonical absolute path.
    #[must_use]
    pub fn absolute(&self) -> &Path {
        &self.absolute
    }

    /// The path relative to the workspace root, with `/` separators. The root
    /// itself is the empty string.
    #[must_use]
    pub fn relative(&self) -> &str {
        &self.relative
    }

    /// Refuse a resource that is a regular file with more than one directory
    /// entry.
    ///
    /// This is the one fact a path rule cannot see. Resolution follows every
    /// symlink, so a link's target is decided by the rule the target's name
    /// matches; a **hardlink** is not a link the resolver follows, it is a
    /// second name for one inode. `public/hard.md` resolves to
    /// `public/hard.md`, so a `public/` allow matches it while the bytes it
    /// reads are the ones `internal/b.md` is denied under. The name is the
    /// whole resource, and it is not the whole reach.
    ///
    /// The answer is a refusal, not a rule: a rule decides a name, and the inode
    /// has another name that is not in the request. Nothing in a policy can
    /// release the refusal because the policy was never asked about the other
    /// name. A caller applies this to a **read** or a byte **write** - the
    /// actions whose decision is the name's - after the rule has allowed it, so
    /// a denied name still reports its rule. A rename or a delete moves a
    /// directory entry and not the inode's bytes, so a caller does not apply it
    /// to those; that is what leaves the remedy - unlink the extra name - open.
    ///
    /// # What is checked, and what is not
    ///
    /// Only a regular file is counted. A directory's link count includes its
    /// subdirectories, so it is more than one without a second name and it is
    /// not a resource this rule is about; a FIFO or a device is not either. A
    /// path that does not exist has no inode to count, so a create is unaffected
    /// and the call that follows reports the missing file with its own code.
    /// `metadata` is used and not `symlink_metadata`, deliberately: the path was
    /// resolved before this call, and a link planted in the window between them
    /// is followed exactly as the `open` that follows will follow it. A link's
    /// own link count is one and says nothing about the inode it points at.
    /// `nlink` is a Unix fact: on a platform without it this returns `Ok`, and
    /// this crate's containment is Linux-first for the same reason landlock is.
    ///
    /// # Errors
    ///
    /// Returns [`PermissionError::Hardlinked`] with the resolved path and the
    /// link count when the path is a regular file that another name reaches.
    pub fn require_single_name(&self) -> Result<(), PermissionError> {
        let Ok(metadata) = std::fs::metadata(&self.absolute) else {
            // No inode, no second name. The operation that follows reports the
            // missing or unreadable path with the code that describes it, which
            // is more useful than a link-count refusal about nothing.
            return Ok(());
        };
        if !metadata.is_file() {
            return Ok(());
        }
        let links = link_count(&metadata);
        if links > 1 {
            return Err(PermissionError::Hardlinked {
                path: self.absolute.clone(),
                links,
            });
        }
        Ok(())
    }
}

impl fmt::Display for PathResource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.relative.is_empty() {
            f.write_str(".")
        } else {
            f.write_str(&self.relative)
        }
    }
}

/// An executable and its argv.
///
/// The program is kept as it was written, minus a leading `./`. The broker does
/// not resolve `PATH`: which binary `cargo` becomes is the sandbox's question,
/// and answering it here would make a decision depend on the caller's
/// environment.
///
/// The program and the arguments together are the text a rule is matched
/// against: [`Resource::match_text`] joins them with a space, so
/// `CommandResource::new("cargo", ["publish"])` and the spec form
/// `"cargo publish"` normalize to the same resource. A program built through
/// [`Resource::parse`] is a single word because that form splits on
/// whitespace; an argument that contains whitespace is kept verbatim here, but
/// the spec form cannot spell it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct CommandResource {
    program: String,
    args: Vec<String>,
}

impl CommandResource {
    /// Build a command resource. The program is normalized, the arguments are
    /// kept verbatim, and a NUL anywhere is refused.
    ///
    /// # Errors
    ///
    /// Returns [`PermissionError::EmptyResource`] for an empty `program`,
    /// [`PermissionError::NulByte`] when the program or an argument contains a
    /// NUL, and [`PermissionError::ParentEscape`] for a `..` in `program`.
    pub fn new(program: &str, args: &[String]) -> Result<CommandResource, PermissionError> {
        if program.is_empty() {
            return Err(PermissionError::EmptyResource);
        }
        if program.contains('\0') {
            return Err(PermissionError::NulByte);
        }
        for component in Path::new(program).components() {
            if matches!(component, Component::ParentDir) {
                return Err(PermissionError::ParentEscape {
                    path: program.to_owned(),
                });
            }
        }
        if args.iter().any(|arg| arg.contains('\0')) {
            return Err(PermissionError::NulByte);
        }
        let program = program.strip_prefix("./").unwrap_or(program);
        Ok(CommandResource {
            program: program.to_owned(),
            args: args.to_vec(),
        })
    }

    /// The program, as written minus a leading `./`.
    #[must_use]
    pub fn program(&self) -> &str {
        &self.program
    }

    /// The arguments, verbatim.
    #[must_use]
    pub fn args(&self) -> &[String] {
        &self.args
    }
}

impl fmt::Display for CommandResource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.program)?;
        for arg in &self.args {
            write!(f, " {arg}")?;
        }
        Ok(())
    }
}

/// A network destination: scheme, host, port and path.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct NetworkTarget {
    scheme: String,
    host: String,
    port: u16,
    path: String,
}

impl NetworkTarget {
    /// Parse `[scheme://]host[:port][/path]`.
    ///
    /// The scheme defaults to `https`, the port to the scheme's default, and
    /// the host is lowercased because DNS is case-insensitive. An IPv6 literal
    /// is refused rather than mis-parsed: it needs brackets, and no rule in the
    /// design matches one today.
    ///
    /// A fragment is dropped, not kept: it is never sent to a server, so it is
    /// not part of the resource a rule is matched against. Dropping it here is
    /// what makes that true for every caller, including one that hands in a raw
    /// URL rather than the surface's query-free, fragment-free resource. A `#`
    /// in the match text would make a `#` pattern look live; there is none.
    ///
    /// # Errors
    ///
    /// Returns [`PermissionError::MalformedNetwork`] naming the reason when the
    /// spec is empty, carries a NUL, control or space, has an empty scheme, a
    /// scheme other than http, https, ws or wss, no host, an IPv6 literal, a
    /// non-numeric port or a zero port.
    pub fn parse(spec: &str) -> Result<NetworkTarget, PermissionError> {
        // Drop the fragment before anything else. `#` starts one in a URL, so
        // the head is the resource and the rest is never dialled.
        let spec = match spec.split_once('#') {
            Some((head, _fragment)) => head,
            None => spec,
        };
        let malformed = |message: &'static str| PermissionError::MalformedNetwork {
            spec: spec.to_owned(),
            message,
        };
        if spec.is_empty() {
            return Err(malformed("it is empty"));
        }
        if spec.contains('\0') || spec.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return Err(malformed(
                "it contains a NUL, a control character or a space",
            ));
        }
        let (scheme, rest) = match spec.split_once("://") {
            Some((scheme, rest)) => {
                if scheme.is_empty() {
                    return Err(malformed("it has an empty scheme"));
                }
                (scheme.to_ascii_lowercase(), rest)
            }
            None => ("https".to_owned(), spec),
        };
        let default_port = match scheme.as_str() {
            "http" | "ws" => 80,
            "https" | "wss" => 443,
            _ => return Err(malformed("the scheme must be http, https, ws or wss")),
        };
        let (authority, path) = rest
            .find('/')
            .map_or((rest, ""), |index| (&rest[..index], &rest[index..]));
        if authority.is_empty() {
            return Err(malformed("it has no host"));
        }
        if authority.contains('[') || authority.contains(']') {
            return Err(malformed("IPv6 literals are not supported; use a hostname"));
        }
        let (host, port) = match authority.rsplit_once(':') {
            Some((host, port)) => {
                if host.is_empty() {
                    return Err(malformed("it has no host"));
                }
                let port: u16 = port
                    .parse()
                    .map_err(|_| malformed("the port is not a number"))?;
                if port == 0 {
                    return Err(malformed("the port is zero"));
                }
                (host, port)
            }
            None => (authority, default_port),
        };
        Ok(NetworkTarget {
            scheme,
            host: host.to_ascii_lowercase(),
            port,
            path: path.to_owned(),
        })
    }

    /// The scheme, lowercased.
    #[must_use]
    pub fn scheme(&self) -> &str {
        &self.scheme
    }

    /// The host, lowercased.
    #[must_use]
    pub fn host(&self) -> &str {
        &self.host
    }

    /// The port, explicit or the scheme's default.
    #[must_use]
    pub fn port(&self) -> u16 {
        self.port
    }

    /// The path, empty when the target has none.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }
}

impl fmt::Display for NetworkTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}://{}:{}{}",
            self.scheme, self.host, self.port, self.path
        )
    }
}

/// An MCP server and tool.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct McpTarget {
    server: String,
    tool: String,
}

impl McpTarget {
    /// Parse `server/tool`. Both halves are required: a rule that governs a
    /// whole server is written as a pattern over `server/*`, not as a bare
    /// server name.
    ///
    /// # Errors
    ///
    /// Returns [`PermissionError::MalformedMcp`] naming the reason when the spec
    /// carries a NUL, control or space, is not `server/tool`, has an empty half,
    /// or names more than one tool.
    pub fn parse(spec: &str) -> Result<McpTarget, PermissionError> {
        let malformed = |message: &'static str| PermissionError::MalformedMcp {
            spec: spec.to_owned(),
            message,
        };
        if spec.contains('\0') || spec.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return Err(malformed(
                "it contains a NUL, a control character or a space",
            ));
        }
        let (server, tool) = spec
            .split_once('/')
            .ok_or_else(|| malformed("it must be `server/tool`"))?;
        if server.is_empty() || tool.is_empty() {
            return Err(malformed("it must be `server/tool`"));
        }
        if tool.contains('/') {
            return Err(malformed("it names more than one tool"));
        }
        Ok(McpTarget {
            server: server.to_owned(),
            tool: tool.to_owned(),
        })
    }

    /// The server name.
    #[must_use]
    pub fn server(&self) -> &str {
        &self.server
    }

    /// The tool name.
    #[must_use]
    pub fn tool(&self) -> &str {
        &self.tool
    }
}

impl fmt::Display for McpTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.server, self.tool)
    }
}

/// What an action is asked about.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Resource {
    /// A filesystem path, canonical and inside the root.
    Path(PathResource),
    /// An executable and its argv.
    Command(CommandResource),
    /// A network destination.
    Network(NetworkTarget),
    /// An MCP server and tool.
    Mcp(McpTarget),
    /// A name: a skill, a plan, an agent, a secret, a budget, a kernel.
    Name(String),
}

impl Resource {
    /// Parse a resource for `action` out of the text a caller supplies.
    ///
    /// The root is used only for [`ResourceKind::Path`]; every other kind is
    /// self-contained. The kind check is the reason this takes the action: a
    /// request with the wrong kind of resource is refused, not reinterpreted.
    ///
    /// A [`ResourceKind::Command`] spec is split on whitespace into a program
    /// and its arguments, so `"cargo publish"` is the command `cargo` with the
    /// single argument `publish` - the same normalized resource the argv form
    /// `CommandResource::new("cargo", ["publish"])` builds. There is no
    /// quoting convention: an argument that contains whitespace is built
    /// through [`CommandResource::new`] instead, and this form cannot spell it.
    ///
    /// # Errors
    ///
    /// Returns the refusal of the parser for the action's kind. A path can
    /// return [`PermissionError::EmptyResource`], [`PermissionError::NulByte`],
    /// [`PermissionError::RelativeRoot`], [`PermissionError::ParentEscape`],
    /// [`PermissionError::EscapesRoot`] or [`PermissionError::Unresolvable`]; a
    /// command can return [`PermissionError::EmptyResource`],
    /// [`PermissionError::NulByte`] or [`PermissionError::ParentEscape`] for
    /// its program and [`PermissionError::NulByte`] for an argument; a network
    /// target returns [`PermissionError::MalformedNetwork`]; an MCP target
    /// returns [`PermissionError::MalformedMcp`]; and a name returns
    /// [`PermissionError::MalformedName`].
    pub fn parse(action: Action, spec: &str, root: &Path) -> Result<Resource, PermissionError> {
        match action.kind() {
            ResourceKind::Path => Ok(Resource::Path(PathResource::normalize(spec, root)?)),
            ResourceKind::Command => {
                let mut words = spec.split_whitespace();
                let program = words.next().ok_or(PermissionError::EmptyResource)?;
                let args: Vec<String> = words.map(str::to_owned).collect();
                Ok(Resource::Command(CommandResource::new(program, &args)?))
            }
            ResourceKind::Network => Ok(Resource::Network(NetworkTarget::parse(spec)?)),
            ResourceKind::Mcp => Ok(Resource::Mcp(McpTarget::parse(spec)?)),
            ResourceKind::Name => Resource::name(action, spec),
        }
    }

    /// A name resource, validated for its action.
    ///
    /// `proc.kill` takes a pid and nothing else, so the digits are checked
    /// here: a pid of `*` is not a resource, it is a wildcard, and there are no
    /// wildcards in a request.
    ///
    /// # Errors
    ///
    /// Returns [`PermissionError::MalformedName`] naming the reason when the
    /// spec is empty, carries a NUL, control or whitespace, or is not decimal
    /// digits for [`Action::ProcKill`].
    pub fn name(action: Action, spec: &str) -> Result<Resource, PermissionError> {
        let malformed = |message: &'static str| PermissionError::MalformedName {
            spec: spec.to_owned(),
            message,
        };
        if spec.is_empty() {
            return Err(malformed("it is empty"));
        }
        if spec.contains('\0') {
            return Err(malformed("it contains a NUL byte"));
        }
        if spec.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return Err(malformed("it contains whitespace"));
        }
        if action == Action::ProcKill && !spec.chars().all(|c| c.is_ascii_digit()) {
            return Err(malformed("a pid is decimal digits and nothing else"));
        }
        Ok(Resource::Name(spec.to_owned()))
    }

    /// The kind of this resource.
    #[must_use]
    pub fn kind(&self) -> ResourceKind {
        match self {
            Resource::Path(_) => ResourceKind::Path,
            Resource::Command(_) => ResourceKind::Command,
            Resource::Network(_) => ResourceKind::Network,
            Resource::Mcp(_) => ResourceKind::Mcp,
            Resource::Name(_) => ResourceKind::Name,
        }
    }

    /// The text a [`Pattern`](crate::Pattern) is matched against.
    ///
    /// - a path is matched relative to the root, so a rule means the same thing
    ///   on every machine;
    /// - a command is matched on its program and its arguments, joined by a
    ///   space: `cargo publish`. A pattern that matches the program alone
    ///   governs every argv of that program, which is how a program-only rule
    ///   keeps matching after arguments were added to the text;
    /// - a network target is matched as `scheme://host:port/path`;
    /// - an MCP target as `server/tool`;
    /// - a name as itself.
    #[must_use]
    pub fn match_text(&self) -> String {
        match self {
            Resource::Path(path) => path.relative.clone(),
            Resource::Command(command) => command.to_string(),
            Resource::Network(target) => target.to_string(),
            Resource::Mcp(target) => target.to_string(),
            Resource::Name(name) => name.clone(),
        }
    }

    /// The glob a permission ask offers for this resource.
    ///
    /// A rule written for one file would ask again for the next file in the
    /// same place, so the ask generalises to the smallest useful glob:
    ///
    /// - a path under a directory asks for that directory's subtree
    ///   (`docs/design/inventory.txt` -> `docs/design/**`); a root-level path
    ///   asks for the root's names (`*`);
    /// - a command with arguments asks for that program and any arguments
    ///   (`/usr/bin/cat file` -> `/usr/bin/cat **`); a bare program asks for
    ///   itself;
    /// - a network target with a path asks for that host and port's paths
    ///   (`https://example.com:443/**`); an empty path asks for itself;
    /// - an MCP target asks for every tool of that server (`server/*`);
    /// - a name is kept exact because names have no hierarchy to generalise.
    ///
    /// The pattern always matches the resource it came from.
    #[must_use]
    pub fn permission_pattern(&self) -> String {
        match self {
            Resource::Path(path) => {
                if let Some((parent, _)) = path.relative.rsplit_once('/') {
                    if parent.is_empty() {
                        String::from("*")
                    } else {
                        format!("{parent}/**")
                    }
                } else {
                    String::from("*")
                }
            }
            Resource::Command(command) => {
                if command.args.is_empty() {
                    command.program.clone()
                } else {
                    format!("{} **", command.program)
                }
            }
            Resource::Network(target) => {
                if target.path.is_empty() {
                    target.to_string()
                } else {
                    format!("{}://{}:{}/**", target.scheme, target.host, target.port)
                }
            }
            Resource::Mcp(target) => format!("{}/*", target.server),
            Resource::Name(name) => name.clone(),
        }
    }
}

impl fmt::Display for Resource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Resource::Path(path) => write!(f, "{path}"),
            Resource::Command(command) => write!(f, "{command}"),
            Resource::Network(target) => write!(f, "{target}"),
            Resource::Mcp(target) => write!(f, "{target}"),
            Resource::Name(name) => f.write_str(name),
        }
    }
}

/// How many symlinks one resolution may follow before the path is refused as a
/// cycle. The number is the kernel's own limit, so a path that resolves here
/// resolves there too.
const MAX_SYMLINK_HOPS: u32 = 40;

/// Why a path could not be resolved.
enum ResolveFailure {
    /// More than [`MAX_SYMLINK_HOPS`] symlinks, so the path is a cycle or
    /// pathological.
    Loop(PathBuf),
    /// A symlink could not be read, or its target could not be examined.
    Unreadable { path: PathBuf, message: String },
}

/// Turn a resolution failure into the refusal a caller sees.
fn resolve_error(failure: ResolveFailure) -> PermissionError {
    match failure {
        ResolveFailure::Loop(path) => PermissionError::Unresolvable {
            path,
            message: "a symlink cycle".to_owned(),
        },
        ResolveFailure::Unreadable { path, message } => {
            PermissionError::Unresolvable { path, message }
        }
    }
}

/// The root every path resource is normalized against: absolute, existing, and
/// resolved.
///
/// This is the one place a root is derived, and it is called once, from
/// [`Broker::new`](crate::Broker::new). Every later comparison uses the value it
/// returned. Deriving the root again at use time is what let a root that was
/// replaced by a symlink after construction rebind containment: the check and
/// the report disagreed, and a read of `/etc/passwd` was allowed by a broker
/// whose `root()` named a directory under `/tmp`.
///
/// Three refusals, each for a way a root can lie about itself:
///
/// - a relative root would resolve against the process's working directory, so
///   the same configuration would mean different directories on different
///   machines, and the empty string would become `/`;
/// - a root that does not exist cannot be canonicalized, so it would have to be
///   stored as written, and a symlink could take its place afterwards;
/// - a root that is not a directory cannot contain anything.
///
/// # Errors
///
/// Returns [`PermissionError::RelativeRoot`] when `root` is not absolute,
/// and [`PermissionError::MissingRoot`] when it cannot be canonicalized or
/// is not a directory.
pub fn canonical_root(root: &Path) -> Result<PathBuf, PermissionError> {
    if !root.is_absolute() {
        return Err(PermissionError::RelativeRoot {
            root: root.to_path_buf(),
        });
    }
    let canonical = std::fs::canonicalize(root).map_err(|_| PermissionError::MissingRoot {
        path: root.to_path_buf(),
    })?;
    if !canonical.is_dir() {
        return Err(PermissionError::MissingRoot { path: canonical });
    }
    Ok(canonical)
}

/// Resolve `path` to an absolute path with every symlink followed.
///
/// This is `canonicalize` that also works when the leaf does not exist, and the
/// difference matters for containment: the walk reads each component with
/// `symlink_metadata`, and when a component *is* a symlink it reads the target
/// and splices it into the remaining work. A dangling link is therefore
/// resolved to where it points, not kept as its own name, which is the whole
/// reason this function exists.
///
/// A `..` is resolved against what has been walked so far, not refused. It
/// reaches this function in one of two ways, and both are the tree's shape
/// rather than the caller's claim: a caller's own `..` is refused earlier, in
/// [`PathResource::normalize`], and a `..` inside a symlink target is ordinary.
/// `node_modules/.bin/tsc` is a link to `../typescript/bin/tsc`, so refusing it
/// would refuse every such tree. Containment is decided at the end, on the fully
/// resolved path, which is the check that actually matters.
///
/// A component that does not exist is taken as itself. Everything after it is
/// taken as itself too, which is correct: a path cannot contain a symlink below
/// a component that is not there.
fn resolve_path(path: &Path) -> Result<PathBuf, ResolveFailure> {
    use std::collections::VecDeque;

    let mut resolved = PathBuf::from("/");
    let mut pending: VecDeque<PathBuf> = path
        .components()
        .filter(|component| !matches!(component, Component::Prefix(_)))
        .map(|component| PathBuf::from(component.as_os_str()))
        .collect();
    let mut hops: u32 = 0;
    while let Some(component) = pending.pop_front() {
        let name = component.as_os_str();
        if name == "/" {
            resolved = PathBuf::from("/");
            continue;
        }
        if name == "." {
            continue;
        }
        if name == ".." {
            resolved.pop();
            continue;
        }
        let candidate = resolved.join(&component);
        let is_link = std::fs::symlink_metadata(&candidate)
            .is_ok_and(|metadata| metadata.file_type().is_symlink());
        if !is_link {
            resolved = candidate;
            continue;
        }
        hops += 1;
        if hops > MAX_SYMLINK_HOPS {
            return Err(ResolveFailure::Loop(path.to_path_buf()));
        }
        let target =
            std::fs::read_link(&candidate).map_err(|error| ResolveFailure::Unreadable {
                path: candidate.clone(),
                message: format!("its symlink target could not be read: {error}"),
            })?;
        if target.is_absolute() {
            resolved = PathBuf::from("/");
        }
        for part in target
            .components()
            .filter(|component| !matches!(component, Component::Prefix(_)))
            .map(|component| PathBuf::from(component.as_os_str()))
            .rev()
        {
            pending.push_front(part);
        }
    }
    Ok(resolved)
}

/// The number of directory entries that name `metadata`'s inode.
///
/// A private helper so the `cfg` for a Unix-only fact is in one place.
/// [`PathResource::require_single_name`] is the only caller and explains why
/// the check exists. On a platform whose `Metadata` does not carry a link
/// count, the answer is one: no second name can be proved, and this crate
/// already treats Linux as the boundary it can hold.
#[cfg(unix)]
fn link_count(metadata: &std::fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;

    metadata.nlink()
}

/// The number of directory entries that name an inode, where the platform
/// keeps one.
#[cfg(not(unix))]
fn link_count(_metadata: &std::fs::Metadata) -> u64 {
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOT: &str = "/automata-test-root-that-does-not-exist";

    #[test]
    fn a_relative_path_is_relative_to_the_root() -> Result<(), Box<dyn std::error::Error>> {
        let path = PathResource::normalize("src/main.rs", Path::new(ROOT))?;
        assert_eq!(path.relative(), "src/main.rs");
        assert!(path.absolute().ends_with("src/main.rs"));
        Ok(())
    }

    #[test]
    fn the_root_itself_is_the_empty_relative_path() -> Result<(), Box<dyn std::error::Error>> {
        let path = PathResource::normalize(".", Path::new(ROOT))?;
        assert_eq!(path.relative(), "");
        assert_eq!(path.to_string(), ".");
        Ok(())
    }

    #[test]
    fn a_parent_component_is_refused_even_when_it_stays_inside() {
        let error = PathResource::normalize("src/../src/main.rs", Path::new(ROOT));
        assert!(
            matches!(error, Err(PermissionError::ParentEscape { .. })),
            "{error:?}"
        );
    }

    #[test]
    fn an_absolute_path_outside_the_root_is_refused() {
        let error = PathResource::normalize("/etc/hosts", Path::new(ROOT));
        assert!(
            matches!(error, Err(PermissionError::EscapesRoot { .. })),
            "{error:?}"
        );
    }

    #[test]
    fn an_empty_path_and_a_nul_are_refused() {
        assert!(matches!(
            PathResource::normalize("", Path::new(ROOT)),
            Err(PermissionError::EmptyResource)
        ));
        assert!(matches!(
            PathResource::normalize("a\0b", Path::new(ROOT)),
            Err(PermissionError::NulByte)
        ));
    }

    #[test]
    fn a_command_keeps_its_argv_and_drops_a_leading_dot_slash()
    -> Result<(), Box<dyn std::error::Error>> {
        let command = CommandResource::new(
            "./scripts/gate.sh",
            &["--fast".to_owned(), "a b".to_owned()],
        )?;
        assert_eq!(command.program(), "scripts/gate.sh");
        assert_eq!(command.args().len(), 2);
        assert_eq!(command.to_string(), "scripts/gate.sh --fast a b");
        Ok(())
    }

    #[test]
    fn a_command_with_a_parent_component_is_refused() {
        assert!(matches!(
            CommandResource::new("../evil", &[]),
            Err(PermissionError::ParentEscape { .. })
        ));
    }

    #[test]
    fn the_spec_form_and_the_argv_form_build_one_resource() -> Result<(), Box<dyn std::error::Error>>
    {
        // The blocker: the spec form used to keep the whole string as the
        // program, so `deny proc.exec "cargo publish"` matched the spec form and
        // not the argv form. Both now normalize to the program plus its argv.
        let from_spec = Resource::parse(Action::ProcExec, "cargo publish", Path::new(ROOT))?;
        let from_argv = Resource::Command(CommandResource::new("cargo", &["publish".to_owned()])?);
        assert_eq!(from_spec, from_argv);
        assert_eq!(from_spec.match_text(), "cargo publish");
        assert_eq!(from_spec.to_string(), "cargo publish");

        // Extra whitespace collapses and a trailing word is an argument, not
        // part of the program.
        let spaced = Resource::parse(Action::ProcExec, "  cargo   publish  ", Path::new(ROOT))?;
        assert_eq!(spaced, from_argv);

        // The program alone is still a command with no arguments.
        let bare = Resource::parse(Action::ProcExec, "cargo", Path::new(ROOT))?;
        assert_eq!(bare, Resource::Command(CommandResource::new("cargo", &[])?));
        assert_eq!(bare.match_text(), "cargo");
        Ok(())
    }

    #[test]
    fn a_network_target_defaults_its_scheme_and_port() -> Result<(), Box<dyn std::error::Error>> {
        let target = NetworkTarget::parse("Example.COM/api/v1")?;
        assert_eq!(target.scheme(), "https");
        assert_eq!(target.host(), "example.com");
        assert_eq!(target.port(), 443);
        assert_eq!(target.path(), "/api/v1");
        assert_eq!(target.to_string(), "https://example.com:443/api/v1");
        Ok(())
    }

    #[test]
    fn an_explicit_port_wins_over_the_default() -> Result<(), Box<dyn std::error::Error>> {
        let target = NetworkTarget::parse("http://localhost:8080/health")?;
        assert_eq!(target.port(), 8080);
        assert_eq!(target.to_string(), "http://localhost:8080/health");
        Ok(())
    }

    #[test]
    fn a_network_fragment_is_dropped_from_the_resource() -> Result<(), Box<dyn std::error::Error>> {
        // The resource is what a rule is matched against. A fragment is never
        // sent, so it is not part of it: the match text is the path without
        // the `#`, and a `#` pattern can never find one there.
        let target = NetworkTarget::parse("https://example.com:443/api#v1")?;
        assert_eq!(target.path(), "/api");
        assert_eq!(target.to_string(), "https://example.com:443/api");
        assert!(!target.to_string().contains('#'));

        // A fragment with no path is dropped before the authority is read, so
        // it cannot masquerade as part of the host either.
        let bare = NetworkTarget::parse("https://example.com#v1")?;
        assert_eq!(bare.host(), "example.com");
        assert_eq!(bare.to_string(), "https://example.com:443");
        Ok(())
    }

    #[test]
    fn a_network_target_without_a_scheme_we_know_is_refused() {
        assert!(matches!(
            NetworkTarget::parse("gopher://example.com"),
            Err(PermissionError::MalformedNetwork { .. })
        ));
        assert!(matches!(
            NetworkTarget::parse(""),
            Err(PermissionError::MalformedNetwork { .. })
        ));
        assert!(matches!(
            NetworkTarget::parse("http://:80"),
            Err(PermissionError::MalformedNetwork { .. })
        ));
        assert!(matches!(
            NetworkTarget::parse("http://example.com:0"),
            Err(PermissionError::MalformedNetwork { .. })
        ));
    }

    #[test]
    fn an_ipv6_literal_and_a_control_character_are_refused() {
        // Both fail closed today; the tests pin that. An IPv6 literal needs
        // brackets and no rule in the design matches one, and a control
        // character is how a host or a path is smuggled past a check.
        for spec in [
            "http://[::1]:8080/x",
            "https://[2001:db8::1]/",
            "http://example.com/a\u{7}b",
            "http://example.com/a b",
        ] {
            assert!(
                matches!(
                    NetworkTarget::parse(spec),
                    Err(PermissionError::MalformedNetwork { .. })
                ),
                "`{spec}` must be refused"
            );
        }
        // The scan covers the whole spec, so a space or a control character in
        // the path is refused too; a clean path with the same host still parses.
        assert!(NetworkTarget::parse("https://example.com/ok").is_ok());
    }

    #[test]
    fn an_mcp_target_needs_both_halves() -> Result<(), Box<dyn std::error::Error>> {
        let target = McpTarget::parse("knowledge/recall")?;
        assert_eq!(target.server(), "knowledge");
        assert_eq!(target.tool(), "recall");
        assert!(McpTarget::parse("knowledge").is_err());
        assert!(McpTarget::parse("knowledge/").is_err());
        assert!(McpTarget::parse("/recall").is_err());
        assert!(McpTarget::parse("a/b/c").is_err());
        Ok(())
    }

    #[test]
    fn a_pid_is_digits_and_nothing_else() -> Result<(), Box<dyn std::error::Error>> {
        assert!(Resource::name(Action::ProcKill, "4321").is_ok());
        assert!(Resource::name(Action::ProcKill, "*").is_err());
        assert!(Resource::name(Action::SkillCall, "review").is_ok());
        assert!(Resource::name(Action::SkillCall, "").is_err());
        assert!(Resource::name(Action::SkillCall, "two words").is_err());
        Ok(())
    }

    #[test]
    fn parse_dispatches_on_the_actions_kind() -> Result<(), Box<dyn std::error::Error>> {
        let root = Path::new(ROOT);
        assert_eq!(
            Resource::parse(Action::FsWrite, "notes/a.md", root)?.kind(),
            ResourceKind::Path
        );
        assert_eq!(
            Resource::parse(Action::ProcExec, "cargo", root)?.kind(),
            ResourceKind::Command
        );
        assert_eq!(
            Resource::parse(Action::NetHttp, "example.com", root)?.kind(),
            ResourceKind::Network
        );
        assert_eq!(
            Resource::parse(Action::McpCall, "knowledge/recall", root)?.kind(),
            ResourceKind::Mcp
        );
        assert_eq!(
            Resource::parse(Action::SkillCall, "review", root)?.kind(),
            ResourceKind::Name
        );
        Ok(())
    }

    #[test]
    fn the_match_text_is_the_relative_path() -> Result<(), Box<dyn std::error::Error>> {
        let root = Path::new(ROOT);
        let resource = Resource::parse(Action::FsWrite, ".git/config", root)?;
        assert_eq!(resource.match_text(), ".git/config");
        assert_eq!(resource.to_string(), ".git/config");
        Ok(())
    }

    #[test]
    fn a_second_name_to_one_inode_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        let fixture = automata_testkit::TempDir::new("permissions-single-name")?;
        let root = fixture.path();
        std::fs::create_dir(root.join("public"))?;
        std::fs::create_dir(root.join("internal"))?;
        let secret = root.join("internal/b.md");
        std::fs::write(&secret, "SECRET\n")?;

        // A single-named file is ordinary: the check is about a second name and
        // not about the content or the folder.
        let ordinary = PathResource::normalize("internal/b.md", root)?;
        ordinary.require_single_name()?;

        // A hardlink is a second directory entry for the same inode, and the
        // resolved path of either name is that name. Both are refused, and the
        // refusal quotes the path and the count.
        let alias = root.join("public/hard.md");
        std::fs::hard_link(&secret, &alias)?;
        let resolved = PathResource::normalize("public/hard.md", root)?;
        assert_eq!(resolved.relative(), "public/hard.md");
        match resolved.require_single_name() {
            Err(PermissionError::Hardlinked { path, links }) => {
                assert_eq!(path, resolved.absolute());
                assert_eq!(links, 2);
            }
            other => return Err(format!("the hardlink was not refused: {other:?}").into()),
        }
        assert!(matches!(
            PathResource::normalize("internal/b.md", root)?.require_single_name(),
            Err(PermissionError::Hardlinked { links: 2, .. })
        ));

        // A directory's link count includes its subdirectories. It is not a
        // second name and it is not refused.
        std::fs::create_dir(root.join("public/nested"))?;
        PathResource::normalize("public", root)?.require_single_name()?;

        // Removing the extra name makes the first one single again; the check
        // follows the tree, not a cached answer.
        std::fs::remove_file(&alias)?;
        PathResource::normalize("internal/b.md", root)?.require_single_name()?;
        Ok(())
    }

    #[test]
    fn a_cyclic_symlink_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        // The only bound that turns a cycle into a refusal instead of an
        // unbounded walk. Removing `MAX_SYMLINK_HOPS` must hang this test, not
        // let it pass.
        let fixture = automata_testkit::TempDir::new("permissions-symlink-cycle")?;
        let root = fixture.path();
        std::os::unix::fs::symlink("b", root.join("a"))?;
        std::os::unix::fs::symlink("a", root.join("b"))?;

        let error = PathResource::normalize("a", root).err();
        assert!(
            matches!(error, Some(PermissionError::Unresolvable { .. })),
            "a cyclic link must be unresolvable: {error:?}"
        );
        let error = error.ok_or("the cycle was not refused")?;
        assert_eq!(error.code(), "path.invalid");
        assert!(error.to_string().contains("symlink cycle"), "{error}");
        Ok(())
    }

    #[test]
    fn permission_pattern_generalises_to_a_glob_that_matches_the_resource()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::{Decision, Request, Rule, Scope};

        let root = Path::new(ROOT);
        let cases = [
            (
                Action::FsWrite,
                "docs/design/inventory.txt",
                "docs/design/**",
            ),
            (Action::FsWrite, "a.txt", "*"),
            (
                Action::ProcExec,
                "/usr/bin/cat /tmp/file.txt",
                "/usr/bin/cat **",
            ),
            (Action::ProcExec, "/usr/bin/cat", "/usr/bin/cat"),
            (
                Action::NetHttp,
                "https://example.com/a",
                "https://example.com:443/**",
            ),
            (Action::McpCall, "server/tool", "server/*"),
            (Action::SkillCall, "review", "review"),
        ];
        for (action, spec, expected) in cases {
            let request = Request::parse(action.as_str(), spec, root)?;
            let pattern = request.resource().permission_pattern();
            assert_eq!(pattern, expected, "{spec}");
            let rule = Rule::glob(action, &pattern, Decision::Allow, Scope::Workspace)?;
            assert!(
                rule.matches(&request),
                "the glob {pattern} must match the resource {spec}"
            );
        }
        Ok(())
    }
}
