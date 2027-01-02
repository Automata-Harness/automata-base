//! Identifiers, versions and the shared vocabulary.
//!
//! This crate is the leaf of the dependency graph: it depends on `serde` and
//! on nothing else in the workspace, so everything that needs to name a thing
//! names it here.
//!
//! Two vocabularies live here so far:
//!
//! - [`id`]: the eight prefixed, ordered identifiers, and the generator behind
//!   them.
//! - [`version`]: the protocol and schema versions, and the typed refusal a
//!   mismatch produces.
//!
//! And one name: [`WORKSPACE_MARKER`], the directory that makes a directory a
//! workspace.

pub use crate::devbuild;
pub mod id;
pub mod version;

use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// The executable name the command-line client presents.
pub const CLI_NAME: &str = "replen";

/// The longest Unix socket path the kernel accepts, in bytes.
///
/// Linux's `sockaddr_un.sun_path` is 108 bytes including the terminating NUL,
/// so a path of 107 bytes binds and a path of 108 is refused at the syscall.
/// The daemon's bind, the client that starts it, and the socket fixture all
/// measure against this one value, because three copies of a kernel fact are
/// three chances to drift from it.
pub const SOCKET_PATH_LIMIT: usize = 107;

/// User shell and toolchain environment names safe to pass into sessions.
///
/// This is an allowlist by name, never a wildcard: provider keys, tokens and
/// other credential-shaped variables are deliberately absent. Each component
/// copies only the names listed here from its own environment; the sandbox
/// resolves user tool/config grants only from paths these names describe.
pub const USER_SHELL_ENV: &[&str] = &[
    "SHELL",
    "USER",
    "LOGNAME",
    "TERM",
    "COLORTERM",
    "LC_CTYPE",
    "TZ",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_CACHE_HOME",
    "XDG_STATE_HOME",
    "XDG_RUNTIME_DIR",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "RUSTUP_TOOLCHAIN",
    "UV_PYTHON_INSTALL_DIR",
    "UV_TOOL_DIR",
    "UV_CACHE_DIR",
    "PYENV_ROOT",
    "VIRTUAL_ENV",
    "GOPATH",
    "GOMODCACHE",
    "NPM_CONFIG_PREFIX",
    "PNPM_HOME",
    "GIT_CONFIG_GLOBAL",
    "GIT_CONFIG_SYSTEM",
];

/// The version line printed by the command-line client's `--version` path.
#[must_use]
pub fn cli_version_line() -> String {
    format!("{CLI_NAME} {}", env!("CARGO_PKG_VERSION"))
}

/// The marker directory under a workspace root.
#[must_use]
pub fn workspace_marker_path(root: &Path) -> PathBuf {
    root.join(WORKSPACE_MARKER)
}

/// Whether `root` carries the workspace marker directory.
#[must_use]
pub fn is_workspace_root(root: &Path) -> bool {
    workspace_marker_path(root).is_dir()
}

/// The name of a workspace's marker directory.
///
/// A workspace is a directory with this directory inside it: the marker's
/// presence is what a root walk stops at, and every workspace-owned file lives
/// under it - settings, the project registry, the vault, the skills, the
/// workflows, the derived index and the session logs. It sits here, in the
/// leaf crate every component already depends on, because it is a name rather
/// than a policy: `replen-config` owns what is *in* the directory, and no crate
/// owns what it is *called*.
///
/// **This is the one place the marker is spelled.** A path is built by joining
/// this value, never by writing the name again; where a `const` cannot
/// concatenate, a function returns the path. `crates/replen-core/tests/marker.rs`
/// is the census that fails when a second spelling appears in the code of the
/// crates that build workspace paths, so H8.115e's rename is a change to this
/// value and nothing else.
pub const WORKSPACE_MARKER: &str = ".replen";

/// A client surface a plugin may apply to.
///
/// The three client surfaces are the closed set plugin manifests declare in
/// `targets` and clients announce in their handshake. A surface is
/// applicability, never permission: the permission broker still decides every
/// capability the plugin uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Surface {
    /// The terminal client.
    Tui,
    /// The web client.
    Web,
    /// The desktop GUI client.
    Gui,
}

impl Surface {
    /// Every surface, in manifest order.
    pub const ALL: [Self; 3] = [Self::Tui, Self::Web, Self::Gui];

    /// The manifest/handshake spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Tui => "tui",
            Self::Web => "web",
            Self::Gui => "gui",
        }
    }

    /// Parse one surface spelling.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "tui" => Some(Self::Tui),
            "web" => Some(Self::Web),
            "gui" => Some(Self::Gui),
            _ => None,
        }
    }
}

impl fmt::Display for Surface {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Surface {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value).ok_or_else(|| format!("unknown surface {value:?}; use tui, web or gui"))
    }
}

/// What one extension discovery layer represents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ExtensionLayerKind {
    /// The workspace's own `.replen` directory.
    Workspace,
    /// An ancestor directory's `.replen` directory.
    Ancestor,
    /// The user's global config directory (`~/.replen`).
    Global,
    /// The legacy user global directory (`$XDG_CONFIG_HOME/replen`).
    LegacyGlobal,
}

/// One `.replen`-style directory in extension discovery precedence order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionLayer {
    /// Whether this is the workspace, an ancestor or the global layer.
    pub kind: ExtensionLayerKind,
    /// The directory that holds this layer's extension declarations.
    pub directory: PathBuf,
}

/// Resolve the user's global replen config directory.
///
/// Canonical layout is `~/.replen`: the marker directory sits directly
/// under the user's home. `REPLEN_HOME` overrides it when absolute (used by
/// hermetic tests and installations with a custom home). A missing home yields
/// `None`; the legacy `$XDG_CONFIG_HOME/replen` directory is no longer the
/// canonical root (callers that need legacy reads handle them explicitly).
#[must_use]
pub fn global_replen_dir(home: Option<&Path>, _xdg_config: Option<&Path>) -> Option<PathBuf> {
    if let Some(value) = std::env::var_os("REPLEN_HOME") {
        let path = PathBuf::from(value);
        if path.is_absolute() {
            return Some(path);
        }
    }
    home.map(|home| home.join(WORKSPACE_MARKER))
}

/// Build the extension discovery layers for a workspace.
///
/// Order is highest precedence first: the workspace's own `.replen`,
/// then each ancestor's `.replen` from nearest to farthest, then the global
/// config directory. Cross-client roots and bundled roots are added by each
/// extension crate after these layers.
#[must_use]
pub fn extension_layers(
    root: &Path,
    home: Option<&Path>,
    xdg_config: Option<&Path>,
) -> Vec<ExtensionLayer> {
    let mut layers = Vec::new();
    layers.push(ExtensionLayer {
        kind: ExtensionLayerKind::Workspace,
        directory: workspace_marker_path(root),
    });
    let mut ancestor = root.parent();
    while let Some(directory) = ancestor {
        layers.push(ExtensionLayer {
            kind: ExtensionLayerKind::Ancestor,
            directory: directory.join(WORKSPACE_MARKER),
        });
        ancestor = directory.parent();
    }
    let global = global_replen_dir(home, xdg_config);
    if let Some(global) = &global {
        layers.push(ExtensionLayer {
            kind: ExtensionLayerKind::Global,
            directory: global.clone(),
        });
    }
    let hermetic = std::env::var_os("REPLEN_HOME")
        .map(PathBuf::from)
        .is_some_and(|path| path.is_absolute());
    if !hermetic
        && let Some(legacy) = legacy_global_replen_dir(home, xdg_config)
        && global.as_deref() != Some(legacy.as_path())
        && legacy.is_dir()
    {
        layers.push(ExtensionLayer {
            kind: ExtensionLayerKind::LegacyGlobal,
            directory: legacy,
        });
    }
    layers
}

/// The legacy global directory from explicit `home`/`xdg_config`.
///
/// `$XDG_CONFIG_HOME/replen` when XDG is absolute, else
/// `$HOME/.config/replen`. The legacy directory is read below the canonical
/// global layer with a deprecation warning; `replen config migrate
/// --legacy-global` moves config files into `~/.replen`.
#[must_use]
pub fn legacy_global_replen_dir(home: Option<&Path>, xdg_config: Option<&Path>) -> Option<PathBuf> {
    if let Some(xdg) = xdg_config
        && xdg.is_absolute()
    {
        return Some(xdg.join("replen"));
    }
    home.map(|home| home.join(".config").join("replen"))
}

/// The installed library root for a binary at `executable`.
///
/// `<prefix>/bin/replen` resolves to `<prefix>/lib/replen`, where
/// `install.sh` places bundled REPL-Tools and Go plugins.
#[must_use]
pub fn installed_library_root_for(executable: &Path) -> Option<PathBuf> {
    let bin = executable.parent()?;
    let prefix = bin.parent()?;
    Some(prefix.join("lib").join("replen"))
}

/// The installed library root for the current executable, when it has one.
#[must_use]
pub fn installed_library_root() -> Option<PathBuf> {
    let executable = std::env::current_exe().ok()?;
    installed_library_root_for(&executable)
}

pub use id::{AddonId, EventId, IdError, ItemId, NodeId, PlanId, RunId, SessionId, SkillId};
pub use version::{DAEMON_API, PROTOCOL, SCHEMA, Version, VersionError, VersionMismatch, build_id};
#[cfg(test)]
mod extension_layer_tests {
    use super::*;

    #[test]
    fn extension_layers_prefer_workspace_then_nearest_parent_then_global() {
        let root = Path::new("/work/a/b/project");
        let layers = extension_layers(root, Some(Path::new("/home/u")), Some(Path::new("/xdg")));
        let got: Vec<(ExtensionLayerKind, PathBuf)> = layers
            .into_iter()
            .map(|layer| (layer.kind, layer.directory))
            .collect();
        let marker = WORKSPACE_MARKER;
        assert_eq!(
            got,
            vec![
                (
                    ExtensionLayerKind::Workspace,
                    PathBuf::from(format!("/work/a/b/project/{marker}"))
                ),
                (
                    ExtensionLayerKind::Ancestor,
                    PathBuf::from(format!("/work/a/b/{marker}"))
                ),
                (
                    ExtensionLayerKind::Ancestor,
                    PathBuf::from(format!("/work/a/{marker}"))
                ),
                (
                    ExtensionLayerKind::Ancestor,
                    PathBuf::from(format!("/work/{marker}"))
                ),
                (
                    ExtensionLayerKind::Ancestor,
                    PathBuf::from(format!("/{marker}"))
                ),
                (
                    ExtensionLayerKind::Global,
                    PathBuf::from(format!("/home/u/{WORKSPACE_MARKER}"))
                ),
            ]
        );
    }

    #[test]
    fn global_replen_dir_is_home_dot_replen() {
        assert_eq!(
            global_replen_dir(Some(Path::new("/home/u")), Some(Path::new("rel"))),
            Some(PathBuf::from(format!("/home/u/{WORKSPACE_MARKER}")))
        );
        assert_eq!(
            global_replen_dir(Some(Path::new("/home/u")), Some(Path::new("/abs"))),
            Some(PathBuf::from(format!("/home/u/{WORKSPACE_MARKER}")))
        );
        assert_eq!(global_replen_dir(None, None), None);
    }

    #[test]
    fn installed_library_root_is_a_sibling_of_bin() {
        assert_eq!(
            installed_library_root_for(Path::new("/opt/replen/bin/replen")),
            Some(PathBuf::from("/opt/replen/lib/replen"))
        );
    }
}
