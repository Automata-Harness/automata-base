//! The profile itself: grants, a working directory, a network mode.
//!
//! [`Profile::kernel`] is the one profile this build constructs, and it is
//! written down here rather than assembled by a caller so that "what a kernel
//! may touch" is one function a reviewer can read. Everything else is a builder
//! that refuses what it cannot express.
//!
//! # Why the workspace is writable and not executable
//!
//! A cell writes files; that is most of what a coding session does. A cell that
//! could also *execute* what it writes could write a program and run it, and
//! every rule in the profile would then be a rule about a process it chose.
//! Landlock keeps those apart: [`Access::ReadWrite`] grants create, write,
//! rename, remove and truncate, and [`Access::ReadExecute`] grants execute, and
//! no grant has both. A cell runs `/usr/bin/python3` over a file it read, which
//! is the same authority as running the file, minus the ability to choose the
//! program.
//!
//! # What the kernel profile does not grant
//!
//! `/proc` is not granted, so a read of `/proc/self/environ` is refused by the
//! ruleset rather than by the file's mode. `/home` is not granted, so a
//! credential file outside the workspace is out of reach. `/tmp` is granted only
//! when the session's own state is under it, which is the case for a fixture and
//! not for a real workspace.
//!
//! # Read-only inside read-write, which landlock cannot express
//!
//! Landlock rights are additive and there is no deny rule. A read-only grant on
//! a path that is already inside a read-write grant therefore **adds nothing**:
//! `<workspace>/python` and `<workspace>/<marker>/venv` are writable through the
//! workspace grant, and a `ro` line for them in `doctor` would be a claim the
//! ruleset does not keep. The profile grants them read-only only when they live
//! outside the workspace; when they live inside, [`Profile::absorbed`] records
//! the residual and `doctor` reports it as writable. Moving them out is what
//! makes the read-only claim true.

use std::ffi::{OsStr, OsString};
use std::fmt::Write as _;
use std::path::{Component, Path, PathBuf};

use crate::replen_core::WORKSPACE_MARKER;

use crate::replen_sandbox::error::{GrantRefusal, SandboxError};
use crate::replen_sandbox::grant::{Access, Grant, Need};
use crate::replen_sandbox::network::NetworkMode;

/// The system directories a kernel reads.
///
/// Read-only, and one of them is `/etc`: the dynamic loader, the locale and the
/// timezone all live there. `/etc/shadow` is inside it and stays unreadable
/// because its mode is `0600`, which is the file's rule and not this profile's.
///
/// The paths that distributions turn into symlinks - `/bin`, `/sbin`, `/lib`,
/// `/lib64` - are listed even though they resolve into `/usr`, because the
/// profile has to work on a distribution that keeps them apart.
const SYSTEM_READ: &[&str] = &["/usr", "/etc", "/bin", "/sbin", "/lib", "/lib32", "/lib64"];

/// The system directories a kernel executes from.
///
/// Separate from [`SYSTEM_READ`] because execute is a different right: a program
/// is read from `/usr` and executed from `/usr/bin`, and a profile that granted
/// execute on all of `/usr` would let a cell run anything a package dropped in
/// `/usr/share`.
///
/// Three entries need a reason rather than a pattern:
///
/// - `/usr/lib` holds the dynamic loader and the shared libraries, including
///   `libpython`, that the interpreter cannot start without. It is read-execute
///   because `ld.so` may be mapped from there; the directory is not a place a
///   cell writes, so the right does not choose a program.
/// - `/usr/local` is a whole tree by design: distributions and `uv`-managed
///   toolchains install interpreters and `python3` links there. Excluding it
///   would refuse a legitimate interpreter on the hosts that use it; the grant
///   is still read-execute only, so a cell can run what the administrator put
///   there and nothing from the workspace.
/// - the symlinked names (`/bin`, `/sbin`, `/lib`, `/lib64`) are repeated from
///   [`SYSTEM_READ`] because they resolve differently on a distribution that
///   keeps them apart.
const SYSTEM_EXECUTE: &[&str] = &[
    "/usr/bin",
    "/usr/sbin",
    "/usr/lib",
    "/usr/lib64",
    "/usr/local",
    "/bin",
    "/sbin",
    "/lib",
    "/lib64",
];

/// The device files a kernel may write.
///
/// Four files, not `/dev`: a cell that can open `/dev/mem` or create a device
/// node is not a cell that is confined. They are optional because a minimal
/// image may not have all of them.
const DEVICES: &[&str] = &["/dev/null", "/dev/zero", "/dev/urandom", "/dev/random"];

/// What a profile decides about one path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// A grant covers it.
    Allowed {
        /// The grant's path.
        grant: PathBuf,
    },
    /// Nothing in the profile covers it.
    Denied {
        /// The path as it resolved, which is the path a message must name.
        path: PathBuf,
        /// What was asked for.
        need: Need,
    },
}

impl Verdict {
    /// Whether the profile allows it.
    #[must_use]
    pub const fn is_allowed(&self) -> bool {
        matches!(self, Self::Allowed { .. })
    }

    /// The path the verdict is about.
    #[must_use]
    pub fn path(&self) -> &Path {
        match self {
            Self::Allowed { grant } => grant,
            Self::Denied { path, .. } => path,
        }
    }
}

impl std::fmt::Display for Verdict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Allowed { grant } => {
                write!(f, "allowed by the grant on {}", grant.display())
            }
            Self::Denied { path, need } => write!(
                f,
                "{} of {} denied: no grant in the profile covers it",
                need.noun(),
                path.display()
            ),
        }
    }
}

/// A path the profile was asked to protect read-only but could not.
///
/// The path is inside a read-write grant, and landlock has no deny rule: a
/// read-only grant beneath the read-write one would change nothing, so the
/// profile does not write one down. The residual is kept instead, so `doctor`
/// can say what is writable rather than print an `ro` line the ruleset does not
/// enforce.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Absorbed {
    path: PathBuf,
    grant: PathBuf,
}

impl Absorbed {
    /// The path that is writable through the covering grant.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The read-write grant that covers it.
    #[must_use]
    pub fn grant(&self) -> &Path {
        &self.grant
    }
}

impl std::fmt::Display for Absorbed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} is writable through the rw grant on {}",
            self.path.display(),
            self.grant.display()
        )
    }
}

/// A working directory, its grants and its network mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    name: String,
    cwd: PathBuf,
    grants: Vec<Grant>,
    absorbed: Vec<Absorbed>,
    network: NetworkMode,
}

impl Profile {
    /// An empty profile: one working directory, no grants, network `off`.
    ///
    /// # Errors
    ///
    /// Refuses a name that is empty and a working directory that is not there.
    /// A profile with no working directory would start a process in a directory
    /// it cannot read, which fails as a broken interpreter rather than as a
    /// broken profile.
    pub fn new(name: &str, cwd: impl AsRef<Path>) -> Result<Self, SandboxError> {
        if name.trim().is_empty() {
            return Err(SandboxError::Wire {
                detail: "a profile needs a name".to_owned(),
            });
        }
        let cwd = resolve_required("working directory", cwd.as_ref())?;
        Ok(Self {
            name: name.to_owned(),
            cwd,
            grants: Vec::new(),
            absorbed: Vec::new(),
            network: NetworkMode::default_for_kernel(),
        })
    }

    /// The profile a kernel runs under.
    ///
    /// The order is the order a reader should check it in: the session's own
    /// writable state first, then the workspace, then what is read, then what is
    /// executed, then the four device files.
    ///
    /// `state` is the session directory, and the artifact tree is inside it: the
    /// supervisor's caller opens `ArtifactStore` at `<state>/out`, so one grant
    /// covers the state and the artifacts a cell writes.
    ///
    /// # What the state grant is worth, which is less than it looks
    ///
    /// In this build `replen-cli` sets `state` to `<workspace>/<marker>/sessions/<id>`,
    /// which is *inside* the workspace, and the session's `events.sqlite`, its
    /// artifact tree and its kernel log all live there. The `rw` grant on the
    /// workspace already covers every one of them, so the grant on `state` adds
    /// nothing in that layout: a cell can rewrite its own audit trail. That is a
    /// real gap, and this comment is where it is admitted rather than papered
    /// over. Closing it means moving the session state out of the workspace in
    /// `crates/replen-cli/src/run.rs`; the grant stays here because it is what
    /// makes the boundary hold the day the state does move, and because a
    /// caller that already keeps its state elsewhere gets it today.
    ///
    /// What the profile does keep out of a cell's reach is everything outside the
    /// workspace: `/home`, `/proc`, the temporary directory unless a caller grants
    /// it, and the system directories, which are read-only or read-execute and
    /// never writable.
    ///
    /// # What this deliberately does not grant
    ///
    /// `/proc`, `/home`, and the temporary directory. `/tmp` is where fixtures
    /// live and where the process temporary directory points, and granting it
    /// would hand back most of what the rest of the profile keeps out. A caller
    /// that passes `TMPDIR` to the kernel - `process::EnvPolicy::interpreter`
    /// does - is the caller that grants it, with
    /// [`Profile::grant_if_present`](Profile::grant_if_present), because only
    /// that caller knows where its temporary files are supposed to land.
    ///
    /// # Errors
    ///
    /// Refuses when the workspace or the state directory is not there. Every
    /// other path is granted when the distribution has it: a profile that
    /// refused to build because this machine has no `/lib64` would be a profile
    /// that only builds on the machine it was written on.
    pub fn kernel(workspace: &Path, state: &Path) -> Result<Self, SandboxError> {
        Self::kernel_with_roots(workspace, state, &[])
    }

    /// The kernel profile, plus read roots the caller names.
    ///
    /// `read_roots` is how `replen run` passes the runtime package it actually
    /// uses, which may be outside the workspace (`REPLEN_PYTHON_PATH`). A root
    /// outside the workspace is granted [`Access::Read`]; a root inside it is
    /// recorded in [`Profile::absorbed`] and **not** granted, because a
    /// read-only grant under a read-write grant changes nothing and would make
    /// `doctor` print a promise landlock does not keep.
    ///
    /// # Errors
    ///
    /// As [`Profile::kernel`], plus a root that exists and cannot be resolved.
    pub fn kernel_with_roots(
        workspace: &Path,
        state: &Path,
        read_roots: &[&Path],
    ) -> Result<Self, SandboxError> {
        let written_workspace: PathBuf = workspace.to_path_buf();
        let mut profile = Self::new("kernel", workspace)?;
        let workspace = profile.cwd.clone();
        // The state path is inside the workspace a cell can write, and it is
        // granted `rw`. A path that claims to be under the workspace but
        // resolves elsewhere is a link a previous cell planted there: granting
        // the resolved target would hand `rw` outside the workspace, so it is
        // refused rather than followed. A state path that is lexically outside
        // the workspace is the caller's own layout (a fixture, or a host that
        // keeps state elsewhere) and keeps its grant.
        let written_state = state;
        if written_state.starts_with(&written_workspace) || written_state.starts_with(&workspace) {
            let resolved = resolve_required("session state", written_state)?;
            if !resolved.starts_with(&workspace) {
                return Err(SandboxError::StateEscaped {
                    state: written_state.to_path_buf(),
                    resolved,
                    workspace,
                });
            }
        }
        profile = profile.grant(state, Access::ReadWrite)?;
        profile = profile.grant(&workspace, Access::ReadWrite)?;

        // The harness's own files: the venv and the runtime. They are read-only
        // when they are outside the workspace. Inside it, the `rw` grant above
        // already covers them and landlock has no deny, so the truthful answer
        // is the residual rather than a no-op `ro` rule.
        let mut candidates: Vec<PathBuf> = vec![
            workspace.join(WORKSPACE_MARKER).join("venv"),
            workspace.join("python"),
        ];
        candidates.extend(read_roots.iter().map(|root| {
            if root.is_absolute() {
                root.to_path_buf()
            } else {
                workspace.join(root)
            }
        }));
        for candidate in candidates {
            let Ok(resolved) = candidate.canonicalize() else {
                // Only a path that is not there is skipped. A grant that exists
                // and cannot be resolved is refused by `grant` below.
                continue;
            };
            if resolved.starts_with(&workspace) {
                if !profile
                    .absorbed
                    .iter()
                    .any(|absorbed| absorbed.path == resolved)
                {
                    profile.absorbed.push(Absorbed {
                        path: resolved,
                        grant: workspace.clone(),
                    });
                }
            } else {
                let grant = Grant::new(resolved, Access::Read);
                if !profile.grants.contains(&grant) {
                    profile.grants.push(grant);
                }
            }
        }

        for path in SYSTEM_READ {
            profile = profile.grant_if_present(path, Access::Read)?;
        }
        for path in SYSTEM_EXECUTE {
            profile = profile.grant_if_present(path, Access::ReadExecute)?;
        }
        for device in DEVICES {
            profile = profile.grant_if_present(device, Access::ReadWrite)?;
        }
        Ok(profile)
    }

    /// Add read and read-execute grants for the user's shell tool/config paths.
    ///
    /// Only the paths named by the allowlisted user environment are considered:
    /// PATH directories, git config locations, cargo/rustup/uv tool homes and
    /// virtualenvs. The workspace itself is never granted execute (it is already
    /// read-write), `$HOME` and its sensitive subtrees (SSH, credentials, cloud
    /// configs) are never granted, and nothing here grants write under HOME.
    ///
    /// # Errors
    ///
    /// Returns the first grant refusal for a path that exists but cannot be
    /// resolved or expressed as a landlock rule.
    pub fn grant_user_environment(
        mut self,
        env: &[(OsString, OsString)],
    ) -> Result<Self, SandboxError> {
        let get = |name: &str| -> Option<&OsStr> {
            env.iter()
                .find(|(key, _)| key.as_os_str() == OsStr::new(name))
                .map(|(_, value)| value.as_os_str())
        };
        let home = get("HOME").map(PathBuf::from);
        let xdg_config = get("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| home.as_ref().map(|home| home.join(".config")));
        let mut candidates: Vec<(PathBuf, Access)> = Vec::new();
        if let Some(home) = &home {
            candidates.push((home.join(".gitconfig"), Access::Read));
            candidates.push((home.join(".local/bin"), Access::ReadExecute));
            candidates.push((home.join(".cargo/bin"), Access::ReadExecute));
            candidates.push((home.join(".cargo/registry"), Access::Read));
            candidates.push((home.join(".cargo/git"), Access::Read));
            candidates.push((home.join(".cargo/config.toml"), Access::Read));
            candidates.push((home.join(".rustup"), Access::ReadExecute));
            candidates.push((home.join(".local/share/uv"), Access::ReadExecute));
        }
        if let Some(git_config) = get("GIT_CONFIG_GLOBAL") {
            candidates.push((PathBuf::from(git_config), Access::Read));
        }
        if let Some(xdg) = &xdg_config {
            candidates.push((xdg.join("git"), Access::Read));
        }
        if let Some(path) = get("PATH") {
            for directory in std::env::split_paths(path) {
                if directory.is_absolute() && !directory.as_os_str().is_empty() {
                    candidates.push((directory, Access::ReadExecute));
                }
            }
        }
        for (name, suffix, access) in [
            ("CARGO_HOME", "bin", Access::ReadExecute),
            ("CARGO_HOME", "registry", Access::Read),
            ("CARGO_HOME", "git", Access::Read),
            ("CARGO_HOME", "config.toml", Access::Read),
            ("RUSTUP_HOME", "", Access::ReadExecute),
            ("UV_PYTHON_INSTALL_DIR", "", Access::ReadExecute),
            ("UV_TOOL_DIR", "", Access::ReadExecute),
            ("VIRTUAL_ENV", "", Access::ReadExecute),
            ("PYENV_ROOT", "", Access::ReadExecute),
            ("GOPATH", "bin", Access::ReadExecute),
            ("GOPATH", "pkg/mod", Access::Read),
            ("GOMODCACHE", "", Access::Read),
        ] {
            if let Some(root) = get(name).map(PathBuf::from) {
                let path = if suffix.is_empty() {
                    root
                } else {
                    root.join(suffix)
                };
                candidates.push((path, access));
            }
        }
        let workspace = self.cwd.clone();
        let home_canonical = home.as_ref().and_then(|home| home.canonicalize().ok());
        for (path, access) in candidates {
            let Ok(resolved) = path.canonicalize() else {
                continue;
            };
            if resolved == workspace || resolved.starts_with(&workspace) {
                continue;
            }
            if let Some(home) = &home_canonical {
                if resolved == *home || home.starts_with(&resolved) {
                    continue;
                }
                if [
                    ".ssh",
                    ".gnupg",
                    ".aws",
                    ".kube",
                    ".docker",
                    ".git-credentials",
                    ".netrc",
                    ".replen",
                    ".config/replen",
                    ".cargo/credentials.toml",
                ]
                .iter()
                .any(|sensitive| {
                    let sensitive = home.join(sensitive);
                    resolved == sensitive || resolved.starts_with(&sensitive)
                }) {
                    continue;
                }
            }
            let grant = Grant::new(resolved, access);
            if !self.grants.contains(&grant) {
                self.grants.push(grant);
            }
        }
        Ok(self)
    }

    /// Add a grant, resolving the path first.
    ///
    /// # Errors
    ///
    /// Refuses a path that is not absolute, does not exist, climbs with `..`, or
    /// is `/`. The refusal names the path, because a grant silently dropped is a
    /// ruleset smaller than the one the caller believes it wrote.
    ///
    /// A write grant on a *file* is allowed and is what the four device grants
    /// are: landlock applies only the rights a file can carry - execute, read,
    /// write, truncate, and device ioctl - so a write grant on `/dev/null` is a
    /// grant on that file and not on `/dev`. This used to claim a directory check
    /// it did not have; there is no such check, because adding one would refuse
    /// `/dev/null` and the four devices are the reason the write access has a file
    /// form at all.
    pub fn grant(mut self, path: impl AsRef<Path>, access: Access) -> Result<Self, SandboxError> {
        let written = path.as_ref();
        let resolved = resolve_grant(written)?;
        let grant = Grant::new(resolved, access);
        if !self.grants.contains(&grant) {
            self.grants.push(grant);
        }
        Ok(self)
    }

    /// Add a grant if the path is there, and skip it if it is not.
    ///
    /// This is for the paths a distribution may or may not have, and it is
    /// deliberately not what [`Profile::grant`] does: a profile written by hand
    /// that names a path which is not there is a mistake, and it is refused.
    ///
    /// # Errors
    ///
    /// Refuses a path that exists and still cannot be a grant.
    pub fn grant_if_present(
        self,
        path: impl AsRef<Path>,
        access: Access,
    ) -> Result<Self, SandboxError> {
        if path.as_ref().exists() {
            self.grant(path, access)
        } else {
            Ok(self)
        }
    }

    /// Set the network mode.
    #[must_use]
    pub fn network(mut self, mode: NetworkMode) -> Self {
        self.network = mode;
        self
    }

    /// The profile's name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The working directory.
    #[must_use]
    pub fn cwd(&self) -> &Path {
        &self.cwd
    }

    /// Every grant, in the order it was written.
    #[must_use]
    pub fn grants(&self) -> &[Grant] {
        &self.grants
    }

    /// The paths a read-write grant covers although they were meant read-only.
    ///
    /// Empty when the runtime and the venv live outside the workspace. A
    /// non-empty list is not a ruleset defect - landlock cannot express the
    /// difference - and it is what `doctor` reports instead of an `ro` line that
    /// would not be true.
    #[must_use]
    pub fn absorbed(&self) -> &[Absorbed] {
        &self.absorbed
    }

    /// The network mode.
    #[must_use]
    pub const fn network_mode(&self) -> &NetworkMode {
        &self.network
    }

    /// Whether the working directory is inside a grant.
    ///
    /// # Errors
    ///
    /// Refuses a profile whose working directory no grant covers, naming the
    /// directory: a process that starts in a directory it cannot read fails as a
    /// broken interpreter, and the reader would have no reason to suspect the
    /// profile.
    pub fn validate(&self) -> Result<(), SandboxError> {
        if self.decide(&self.cwd, Need::List).is_allowed() {
            Ok(())
        } else {
            Err(SandboxError::Missing {
                what: "grant covering the working directory",
                path: self.cwd.clone(),
            })
        }
    }

    /// Whether the profile covers a path for one need.
    ///
    /// A **prediction**, and the doc comment on this crate says what that is
    /// worth: it is how a refusal names a path, because landlock's own refusal
    /// is a bare `EPERM`. The path is canonicalised when it exists, so a symlink
    /// out of the workspace is caught here too, and falls back to a lexical
    /// resolution when it does not, so a write to a file that does not exist yet
    /// is still answerable.
    #[must_use]
    pub fn decide(&self, path: &Path, need: Need) -> Verdict {
        let resolved = self.resolve(path);
        for grant in &self.grants {
            if grant.covers(&resolved, need) {
                return Verdict::Allowed {
                    grant: grant.path().to_path_buf(),
                };
            }
        }
        Verdict::Denied {
            path: resolved,
            need,
        }
    }

    /// The argv `replen-sandbox-exec` is given, ending in its `--` separator.
    ///
    /// The format is this crate's to write and the launcher's to read, and both
    /// sides have a test pinned to the same literal text.
    #[must_use]
    pub fn launcher_args(&self) -> Vec<OsString> {
        let mut args: Vec<OsString> = Vec::with_capacity(6 + self.grants.len() * 2);
        args.push(OsString::from("--cwd"));
        args.push(self.cwd.clone().into_os_string());
        args.push(OsString::from("--net"));
        args.push(OsString::from(self.network.wire()));
        for grant in &self.grants {
            args.push(OsString::from(grant.access().flag()));
            args.push(grant.path().as_os_str().to_owned());
        }
        args.push(OsString::from("--"));
        args
    }

    /// Read back what [`Profile::launcher_args`] wrote.
    ///
    /// # Errors
    ///
    /// Refuses an element that is not part of the format, a flag with no value,
    /// a missing `--`, and anything after it.
    pub fn from_launcher_args(args: &[OsString]) -> Result<Self, SandboxError> {
        let text: Vec<String> = args
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        let mut index = 0;
        let mut cwd: Option<PathBuf> = None;
        let mut network: Option<NetworkMode> = None;
        let mut grants: Vec<(PathBuf, Access)> = Vec::new();
        let mut saw_separator = false;

        while index < text.len() {
            let flag = text[index].clone();
            if flag == "--" {
                index += 1;
                saw_separator = true;
                break;
            }
            let value = text
                .get(index + 1)
                .cloned()
                .ok_or_else(|| SandboxError::Wire {
                    detail: format!("`{flag}` has no value"),
                })?;
            if let Some(access) = Access::from_flag(&flag) {
                grants.push((PathBuf::from(value), access));
            } else if flag == "--cwd" {
                cwd = Some(PathBuf::from(value));
            } else if flag == "--net" {
                network =
                    Some(
                        NetworkMode::parse(&value).map_err(|reason| SandboxError::Wire {
                            detail: reason.to_string(),
                        })?,
                    );
            } else {
                return Err(SandboxError::Wire {
                    detail: format!("`{flag}` is not a launcher flag"),
                });
            }
            index += 2;
        }
        if !saw_separator {
            return Err(SandboxError::Wire {
                detail: "the launcher's arguments do not end in `--`".to_owned(),
            });
        }
        if index != text.len() {
            return Err(SandboxError::Wire {
                detail: format!(
                    "{} argument(s) after the `--` separator",
                    text.len() - index
                ),
            });
        }
        let cwd = cwd.ok_or_else(|| SandboxError::Wire {
            detail: "no `--cwd` in the launcher's arguments".to_owned(),
        })?;
        let mut profile = Self::new("launcher", cwd)?;
        for (path, access) in grants {
            profile = profile.grant(path, access)?;
        }
        if let Some(network) = network {
            profile = profile.network(network);
        }
        Ok(profile)
    }

    /// Every grant and the network mode, one line each, for `doctor`.
    #[must_use]
    pub fn describe(&self) -> String {
        let mut text = format!("profile `{}`\n", self.name);
        let _ = writeln!(text, "  cwd: {}", self.cwd.display());
        let _ = writeln!(text, "  network: {}", self.network.describe());
        let _ = writeln!(text, "  grants ({}):", self.grants.len());
        for grant in &self.grants {
            let _ = writeln!(text, "    {grant}");
        }
        if !self.absorbed.is_empty() {
            text.push_str("  writable, because landlock has no deny:\n");
            for absorbed in &self.absorbed {
                let _ = writeln!(text, "    {absorbed}");
            }
        }
        text
    }

    /// The path as the profile sees it: absolute, symlinks resolved when it
    /// exists, `.` and `..` folded when it does not.
    fn resolve(&self, path: &Path) -> PathBuf {
        let absolute = if path.is_absolute() {
            path.to_path_buf()
        } else {
            self.cwd.join(path)
        };
        absolute
            .canonicalize()
            .unwrap_or_else(|_| lexical(&absolute))
    }
}

/// Resolve a path that must exist, naming what it was for.
fn resolve_required(what: &'static str, path: &Path) -> Result<PathBuf, SandboxError> {
    if !path.is_absolute() {
        return Err(SandboxError::GrantRefused {
            path: path.to_path_buf(),
            reason: GrantRefusal::NotAbsolute,
        });
    }
    path.canonicalize().map_err(|_| SandboxError::Missing {
        what,
        path: path.to_path_buf(),
    })
}

/// Resolve a grant's path, refusing the three shapes a grant must not have.
fn resolve_grant(path: &Path) -> Result<PathBuf, SandboxError> {
    let refuse = |reason| SandboxError::GrantRefused {
        path: path.to_path_buf(),
        reason,
    };
    if !path.is_absolute() {
        return Err(refuse(GrantRefusal::NotAbsolute));
    }
    if path
        .components()
        .any(|component| component == Component::ParentDir)
    {
        return Err(refuse(GrantRefusal::ParentComponent));
    }
    let resolved = path
        .canonicalize()
        .map_err(|_| refuse(GrantRefusal::NotFound))?;
    if resolved.parent().is_none() {
        return Err(refuse(GrantRefusal::FilesystemRoot));
    }
    Ok(resolved)
}

/// Fold `.` and `..` without touching the filesystem.
///
/// Used for a path that does not exist yet, where `canonicalize` cannot help.
/// Popping past the root is a no-op, which is the same answer the kernel gives.
fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

#[cfg(test)]
mod user_environment_tests {
    use super::Profile;
    use crate::replen_sandbox::grant::Need;
    use std::ffi::OsString;
    use std::fs;
    use std::path::{Path, PathBuf};

    fn temp_root(label: &str) -> PathBuf {
        let root = PathBuf::from("/tmp/opencode").join(format!(
            "replen-sandbox-user-env-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |time| time.as_nanos())
        ));
        fs::create_dir_all(&root)
            .unwrap_or_else(|error| panic!("{}: {error:?}", "create temp root"));
        root
    }

    fn touch(path: &Path) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .unwrap_or_else(|error| panic!("{}: {error:?}", "create parent"));
        }
        fs::write(path, b"x").unwrap_or_else(|error| panic!("write fixture file: {error:?}"));
    }

    fn env(pairs: &[(&str, &Path)]) -> Vec<(OsString, OsString)> {
        pairs
            .iter()
            .map(|(name, value)| (OsString::from(name), value.as_os_str().to_os_string()))
            .collect()
    }

    #[test]
    fn grants_user_tools_and_git_config_but_never_home_secrets() {
        let root = temp_root("grants");
        let home = root.join("home");
        let workspace = root.join("workspace");
        fs::create_dir_all(&home).unwrap_or_else(|error| panic!("home: {error:?}"));
        fs::create_dir_all(&workspace).unwrap_or_else(|error| panic!("workspace: {error:?}"));
        let uv = home.join(".local/bin/uv");
        touch(&uv);
        let gitconfig = home.join(".gitconfig");
        touch(&gitconfig);
        let cargo_bin = home.join(".cargo/bin/cargo");
        touch(&cargo_bin);
        let cargo_creds = home.join(".cargo/credentials.toml");
        touch(&cargo_creds);
        let git_creds = home.join(".git-credentials");
        touch(&git_creds);
        let ssh_key = home.join(".ssh/id_rsa");
        touch(&ssh_key);
        let replen_creds = home.join(".config/replen/credentials.toml");
        touch(&replen_creds);
        let xdg_git = home.join(".config/git/config");
        touch(&xdg_git);
        let tool = root.join("tools/bin/mytool");
        touch(&tool);
        let workspace_tool = workspace.join("bin/cell-written");
        touch(&workspace_tool);
        let path = PathBuf::from(
            std::env::join_paths([
                home.join(".local/bin"),
                root.join("tools/bin"),
                workspace.join("bin"),
                home.clone(),
            ])
            .unwrap_or_else(|error| panic!("join path: {error:?}")),
        );
        let env = env(&[
            ("HOME", &home),
            ("XDG_CONFIG_HOME", &home.join(".config")),
            ("PATH", &path),
            ("CARGO_HOME", &home.join(".cargo")),
        ]);
        let profile = Profile::new("user-env", &workspace)
            .unwrap_or_else(|error| panic!("profile: {error:?}"))
            .grant_user_environment(&env)
            .unwrap_or_else(|error| panic!("grant user environment: {error:?}"));
        assert!(profile.decide(&uv, Need::Execute).is_allowed());
        assert!(profile.decide(&tool, Need::Execute).is_allowed());
        assert!(profile.decide(&gitconfig, Need::Read).is_allowed());
        assert!(profile.decide(&xdg_git, Need::Read).is_allowed());
        assert!(profile.decide(&cargo_bin, Need::Execute).is_allowed());
        assert!(!profile.decide(&cargo_creds, Need::Read).is_allowed());
        assert!(!profile.decide(&git_creds, Need::Read).is_allowed());
        assert!(!profile.decide(&ssh_key, Need::Read).is_allowed());
        assert!(!profile.decide(&replen_creds, Need::Read).is_allowed());
        assert!(
            !profile
                .decide(&home.join("anything"), Need::Read)
                .is_allowed()
        );
        assert!(!profile.decide(&workspace_tool, Need::Execute).is_allowed());
        let _ = fs::remove_dir_all(&root);
    }
}
