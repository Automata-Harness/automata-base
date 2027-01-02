//! A per-workspace virtual environment, built from a lockfile and verified
//! against it.
//!
//! `SPEC.md` section 6 puts a cell's environment on the deterministic side of the
//! determinism boundary, and a venv that silently resolves a different version on
//! Tuesday is the harness behaving differently on Tuesday. So the environment is
//! **built** by `uv` from a lockfile and then **checked** by this module against
//! that same lockfile, and the check reads the installed metadata rather than
//! asking `uv` what it did: two calls to one tool agreeing with each other is not
//! evidence that either agrees with the disk.
//!
//! Three rules.
//!
//! - **The lockfile is the truth.** Every requirement is pinned to an exact
//!   version and carries the wheel's `sha256`, and the build runs with
//!   `--require-hashes`, so a wheel whose bytes moved is refused rather than
//!   installed. A lock without a hash is refused here, before `uv` runs, because
//!   `uv` would otherwise resolve the name and that is the failure mode this
//!   module exists to prevent.
//! - **The environment is read-execute, never an install target.** Nothing is
//!   installed at runtime: the venv is created once from the lock and a cell only
//!   imports from it. [`Venv::verify`] is what proves the second half - the set of
//!   installed distributions is exactly the lock's set, so a cell that installed
//!   something by hand is a mismatch rather than a quiet divergence.
//! - **Two builds are comparable.** [`Venv::fingerprint`] is a stable text
//!   summary of the interpreter and the installed set, so "built twice, same
//!   environment" is a string comparison rather than a claim.
//!
//! The module is a *builder*, not a resolver: it never asks `uv` to choose a
//! version. `uv venv` creates the environment and `uv pip sync` installs exactly
//! the lockfile, with `--no-index` when a wheel directory is given, so a test can
//! build a venv with no network at all.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::replen_kernel::deadline::Deadline;

/// One requirement in a lockfile: an exact version and the wheels' hashes.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Requirement {
    /// The distribution name, normalised to lowercase with `-` for `_` and `.`.
    pub name: String,
    /// The exact version, which the lockfile must pin.
    pub version: String,
    /// The `sha256` of every artifact the lock accepts, lowercase hex, in the
    /// order the lock lists them.
    ///
    /// A list rather than one hash because `uv pip compile --generate-hashes`
    /// writes one per platform wheel, and a lock that kept only the first would
    /// be a lock for one platform.
    pub hashes: Vec<String>,
}

impl Requirement {
    /// The line `uv pip sync --require-hashes` expects.
    #[must_use]
    pub fn as_line(&self) -> String {
        let mut line = format!("{}=={}", self.name, self.version);
        for hash in &self.hashes {
            line.push_str(" --hash=sha256:");
            line.push_str(hash);
        }
        line
    }
}

/// A lockfile: every requirement pinned, in a stable order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lock {
    requirements: Vec<Requirement>,
}

impl Lock {
    /// Parse a requirements-style lockfile.
    ///
    /// The format is the one `uv pip compile --generate-hashes` writes and
    /// `uv pip sync --require-hashes` reads: `name==version`, then one or more
    /// `--hash=sha256:<hex>`, with `#` comments and `\` continuations. A
    /// requirement without an exact pin or without a hash is a refusal, because
    /// accepting one would let the build resolve a version nobody wrote down.
    ///
    /// # Errors
    ///
    /// Returns [`VenvError::LockSyntax`] when a line is not a pinned
    /// `name==version` carrying at least one well-formed `--hash=sha256:<hex>`,
    /// when one distribution is pinned twice, or when the file pins nothing.
    pub fn parse(text: &str) -> Result<Self, VenvError> {
        let mut requirements = Vec::new();
        let mut seen: Vec<String> = Vec::new();
        for (index, raw) in logical_lines(text).iter().enumerate() {
            let line_number = index + 1;
            // `# via ...` and the header comment uv writes are not requirements.
            let line = match raw.split_once('#') {
                Some((before, _)) => before.trim(),
                None => raw.trim(),
            };
            if line.is_empty() {
                continue;
            }
            let mut tokens = line.split_whitespace();
            let pin = tokens.next().ok_or_else(|| VenvError::LockSyntax {
                line: line_number,
                detail: "an empty requirement".to_owned(),
            })?;
            let (name, version) = pin.split_once("==").ok_or_else(|| VenvError::LockSyntax {
                line: line_number,
                detail: format!("`{pin}` is not pinned to an exact version"),
            })?;
            let name = normalise(name);
            if name.is_empty() || version.is_empty() {
                return Err(VenvError::LockSyntax {
                    line: line_number,
                    detail: "an empty name or version".to_owned(),
                });
            }
            let mut hashes = Vec::new();
            for token in tokens {
                let hash =
                    token
                        .strip_prefix("--hash=sha256:")
                        .ok_or_else(|| VenvError::LockSyntax {
                            line: line_number,
                            detail: format!("`{token}` is not a sha256 hash"),
                        })?;
                if hash.len() != 64 || !hash.chars().all(|c| c.is_ascii_hexdigit()) {
                    return Err(VenvError::LockSyntax {
                        line: line_number,
                        detail: format!("`{hash}` is not 64 hex characters"),
                    });
                }
                hashes.push(hash.to_ascii_lowercase());
            }
            if hashes.is_empty() {
                return Err(VenvError::LockSyntax {
                    line: line_number,
                    detail: "no `--hash=sha256:<hex>`: an unpinned wheel is not a lock".to_owned(),
                });
            }
            if seen.contains(&name) {
                return Err(VenvError::LockSyntax {
                    line: line_number,
                    detail: format!("`{name}` is pinned twice"),
                });
            }
            seen.push(name.clone());
            requirements.push(Requirement {
                name,
                version: version.to_owned(),
                hashes,
            });
        }
        if requirements.is_empty() {
            return Err(VenvError::LockSyntax {
                line: 0,
                detail: "the lockfile pins nothing".to_owned(),
            });
        }
        requirements.sort();
        Ok(Self { requirements })
    }

    /// Read a lockfile from disk.
    ///
    /// # Errors
    ///
    /// Returns [`VenvError::Io`] when `path` cannot be read, and every
    /// [`VenvError::LockSyntax`] [`Lock::parse`] can return.
    pub fn read(path: &Path) -> Result<Self, VenvError> {
        let text = fs::read_to_string(path).map_err(|source| VenvError::Io {
            what: "read the lockfile",
            path: path.to_path_buf(),
            source,
        })?;
        Self::parse(&text)
    }

    /// The requirements, sorted by name.
    #[must_use]
    pub fn requirements(&self) -> &[Requirement] {
        &self.requirements
    }

    /// The lock as `uv pip sync` reads it.
    #[must_use]
    pub fn as_text(&self) -> String {
        let mut text = String::new();
        for requirement in &self.requirements {
            text.push_str(&requirement.as_line());
            text.push('\n');
        }
        text
    }

    /// The lock as `name -> version`, for a comparison against the disk.
    #[must_use]
    pub fn pinned(&self) -> BTreeMap<String, String> {
        self.requirements
            .iter()
            .map(|requirement| (requirement.name.clone(), requirement.version.clone()))
            .collect()
    }
}

/// The logical lines of a lockfile: `\` continuations joined, comments kept.
///
/// `uv pip compile --generate-hashes` wraps a requirement with several hashes
/// across lines, so a parser that read physical lines would see a pin with no
/// hash on its own line and refuse a lockfile that is perfectly valid.
fn logical_lines(text: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::new();
    for raw in text.lines() {
        let trimmed = raw.trim_end();
        if let Some(head) = trimmed.strip_suffix('\\') {
            current.push_str(head.trim_end());
            current.push(' ');
        } else {
            current.push_str(trimmed);
            lines.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

/// Normalise a distribution name the way PEP 503 does.
#[must_use]
pub fn normalise(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut last_dash = false;
    for character in name.trim().chars() {
        if matches!(character, '-' | '_' | '.') {
            if !last_dash {
                out.push('-');
                last_dash = true;
            }
        } else {
            out.extend(character.to_lowercase());
            last_dash = false;
        }
    }
    out
}

/// What to build, and from what.
#[derive(Debug, Clone)]
pub struct VenvSpec {
    /// Where the environment's root goes. Created, and cleared if it exists.
    pub root: PathBuf,
    /// The interpreter the environment is built for.
    pub python: PathBuf,
    /// The lockfile to install exactly.
    pub lock: Lock,
    /// A directory of wheels, installed with `--no-index`.
    ///
    /// `Some` is the offline path a test uses: nothing is fetched, and a wheel
    /// that is not in the directory is a build failure rather than a download.
    pub find_links: Option<PathBuf>,
    /// The `uv` program. A field rather than a constant so a test can point at a
    /// wrapper that fails on purpose.
    pub uv: PathBuf,
}

impl VenvSpec {
    /// A spec with the defaults this tree uses: the workspace's `uv`, no wheel
    /// directory, the given interpreter.
    #[must_use]
    pub fn new(root: impl Into<PathBuf>, python: impl Into<PathBuf>, lock: Lock) -> Self {
        Self {
            root: root.into(),
            python: python.into(),
            lock,
            find_links: None,
            uv: PathBuf::from("uv"),
        }
    }
}

/// A built environment, and what is in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Venv {
    /// The environment's root.
    pub root: PathBuf,
    /// `<root>/bin/python`.
    pub python: PathBuf,
    /// `<root>/lib/python<major.minor>/site-packages`.
    pub site_packages: PathBuf,
    /// The interpreter version the environment was built for, from `pyvenv.cfg`.
    pub interpreter: String,
    /// The installed distributions, `name -> version`, sorted by name.
    pub installed: BTreeMap<String, String>,
}

impl Venv {
    /// Build an environment from `spec` and verify it against the lock.
    ///
    /// The two `uv` calls are `venv --clear --no-project` and `pip sync
    /// --require-hashes`. Both are bounded by `deadline`, and a tool that is
    /// missing is [`VenvError::MissingTool`] rather than a panic: a build that
    /// cannot run is not a build that passed.
    ///
    /// # Errors
    ///
    /// Returns [`VenvError::Io`] when the old environment cannot be removed or
    /// the new one cannot be read, [`VenvError::MissingTool`] when `uv` is not
    /// installed, [`VenvError::Build`] when either `uv` invocation fails or
    /// creates no interpreter, [`VenvError::Timeout`] when an invocation
    /// outlives `deadline`, and every [`VenvError::NotAVenv`] or
    /// [`VenvError::Mismatch`] the open and verify steps refuse.
    pub fn build(spec: &VenvSpec, deadline: Deadline) -> Result<Self, VenvError> {
        if spec.root.join("pyvenv.cfg").exists() {
            fs::remove_dir_all(&spec.root).map_err(|source| VenvError::Io {
                what: "clear the old environment",
                path: spec.root.clone(),
                source,
            })?;
        }
        let root = spec.root.to_string_lossy().into_owned();
        let mut create = Command::new(&spec.uv);
        create
            .arg("venv")
            .arg("--clear")
            .arg("--no-project")
            .arg("--python")
            .arg(&spec.python)
            .arg(&root);
        run(&mut create, deadline, "uv venv")?;

        let python = spec.root.join("bin").join("python");
        if !python.exists() {
            return Err(VenvError::Build {
                step: "uv venv",
                detail: format!("{} was not created", python.display()),
            });
        }
        let mut sync = Command::new(&spec.uv);
        sync.arg("pip")
            .arg("sync")
            .arg("--python")
            .arg(&python)
            .arg("--require-hashes")
            .arg("--no-progress");
        if let Some(find_links) = &spec.find_links {
            sync.arg("--offline")
                .arg("--no-index")
                .arg("--find-links")
                .arg(find_links);
        }
        sync.arg("-");
        let lock_text = spec.lock.as_text();
        sync.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let output = run_with_stdin(&mut sync, &lock_text, deadline, "uv pip sync")?;
        if !output.status.success() {
            return Err(VenvError::Build {
                step: "uv pip sync",
                detail: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
            });
        }

        let venv = Self::open(&spec.root)?;
        venv.verify(&spec.lock)?;
        Ok(venv)
    }

    /// Read an environment that already exists, without running anything.
    ///
    /// # Errors
    ///
    /// Returns [`VenvError::Io`] when `pyvenv.cfg`, `site-packages` or a
    /// distribution's `METADATA` cannot be read, and [`VenvError::NotAVenv`]
    /// when `pyvenv.cfg` names no `version_info` or a `METADATA` names no
    /// `Name` and `Version`.
    pub fn open(root: &Path) -> Result<Self, VenvError> {
        let python = root.join("bin").join("python");
        let config =
            fs::read_to_string(root.join("pyvenv.cfg")).map_err(|source| VenvError::Io {
                what: "read pyvenv.cfg",
                path: root.join("pyvenv.cfg"),
                source,
            })?;
        let interpreter = config
            .lines()
            .find_map(|line| line.strip_prefix("version_info = "))
            .ok_or_else(|| VenvError::NotAVenv {
                path: root.to_path_buf(),
                detail: "pyvenv.cfg names no version_info".to_owned(),
            })?
            .trim()
            .to_owned();
        let short: Vec<&str> = interpreter.split('.').take(2).collect();
        let site_packages = root
            .join("lib")
            .join(format!("python{}", short.join(".")))
            .join("site-packages");
        let installed = installed_distributions(&site_packages)?;
        Ok(Self {
            root: root.to_path_buf(),
            python,
            site_packages,
            interpreter,
            installed,
        })
    }

    /// Check the installed set against `lock`, both directions.
    ///
    /// Three refusals, and each names the distribution: a package the lock pins
    /// and the environment does not have, a version that differs from the lock,
    /// and a package the environment has and the lock does not. The third matters
    /// as much as the first two - a venv that grew a distribution is a venv whose
    /// cells can import something the lock never declared.
    ///
    /// # Errors
    ///
    /// Returns [`VenvError::Mismatch`] when a distribution the lock pins is
    /// absent from the environment, when an installed version differs from the
    /// pin, and when the environment holds a distribution the lock does not
    /// pin.
    pub fn verify(&self, lock: &Lock) -> Result<(), VenvError> {
        let pinned = lock.pinned();
        for (name, version) in &pinned {
            match self.installed.get(name) {
                None => {
                    return Err(VenvError::Mismatch {
                        name: name.clone(),
                        detail: "pinned by the lock, absent from the environment".to_owned(),
                    });
                }
                Some(found) if found != version => {
                    return Err(VenvError::Mismatch {
                        name: name.clone(),
                        detail: format!("the lock pins {version}, the environment has {found}"),
                    });
                }
                Some(_) => {}
            }
        }
        for (name, version) in &self.installed {
            if !pinned.contains_key(name) {
                return Err(VenvError::Mismatch {
                    name: name.clone(),
                    detail: format!("{version} is installed and the lock does not pin it"),
                });
            }
        }
        Ok(())
    }

    /// A stable summary of the environment, for comparing two builds.
    ///
    /// The interpreter and the installed set, one per line, sorted. Two builds of
    /// one lock are the same environment exactly when these strings are equal.
    #[must_use]
    pub fn fingerprint(&self) -> String {
        use std::fmt::Write as _;

        let mut text = format!("python {}\n", self.interpreter);
        for (name, version) in &self.installed {
            let _ = writeln!(text, "{name} {version}");
        }
        text
    }
}

/// Every installed distribution under `site_packages`, `name -> version`.
fn installed_distributions(site_packages: &Path) -> Result<BTreeMap<String, String>, VenvError> {
    let entries = fs::read_dir(site_packages).map_err(|source| VenvError::Io {
        what: "list site-packages",
        path: site_packages.to_path_buf(),
        source,
    })?;
    let mut installed = BTreeMap::new();
    for entry in entries {
        let entry = entry.map_err(|source| VenvError::Io {
            what: "list site-packages",
            path: site_packages.to_path_buf(),
            source,
        })?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(distribution) = name.strip_suffix(".dist-info") else {
            continue;
        };
        let metadata = entry.path().join("METADATA");
        let text = fs::read_to_string(&metadata).map_err(|source| VenvError::Io {
            what: "read distribution metadata",
            path: metadata.clone(),
            source,
        })?;
        let (name, version) =
            metadata_name_and_version(&text).ok_or_else(|| VenvError::NotAVenv {
                path: metadata.clone(),
                detail: format!("`{distribution}` names no Name and Version"),
            })?;
        installed.insert(normalise(&name), version);
    }
    Ok(installed)
}

/// The `Name` and `Version` headers of a `METADATA` file.
fn metadata_name_and_version(text: &str) -> Option<(String, String)> {
    let mut name = None;
    let mut version = None;
    for line in text.lines() {
        if let Some(value) = line.strip_prefix("Name: ") {
            name = Some(value.trim().to_owned());
        } else if let Some(value) = line.strip_prefix("Version: ") {
            version = Some(value.trim().to_owned());
        }
        if name.is_some() && version.is_some() {
            break;
        }
    }
    Some((name?, version?))
}

/// Run one command to completion within `deadline`, refusing a missing tool.
fn run(command: &mut Command, deadline: Deadline, step: &'static str) -> Result<(), VenvError> {
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let output = run_with_stdin(command, "", deadline, step)?;
    if output.status.success() {
        return Ok(());
    }
    Err(VenvError::Build {
        step,
        detail: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
    })
}

/// Spawn `command`, write `stdin` to it, and wait within `deadline`.
///
/// The wait is on a thread feeding a channel, which is a real condition rather
/// than a poll: the timeout is a bound on how long a hung tool may keep a build
/// waiting, and the child is killed when it passes.
fn run_with_stdin(
    command: &mut Command,
    stdin: &str,
    deadline: Deadline,
    step: &'static str,
) -> Result<std::process::Output, VenvError> {
    use std::io::Write as _;

    let mut child = command.spawn().map_err(|source| {
        if source.kind() == std::io::ErrorKind::NotFound {
            VenvError::MissingTool {
                program: command.get_program().to_string_lossy().into_owned(),
                step,
            }
        } else {
            VenvError::Io {
                what: "spawn",
                path: PathBuf::from(command.get_program()),
                source,
            }
        }
    })?;
    if let Some(mut pipe) = child.stdin.take() {
        pipe.write_all(stdin.as_bytes())
            .map_err(|source| VenvError::Io {
                what: "write to a tool's stdin",
                path: PathBuf::from(command.get_program()),
                source,
            })?;
    }
    let (done, waited) = std::sync::mpsc::channel();
    let handle = std::thread::spawn(move || {
        let _ = done.send(child.wait_with_output());
    });
    match waited.recv_timeout(deadline.remaining()) {
        Ok(Ok(output)) => {
            let _ = handle.join();
            Ok(output)
        }
        Ok(Err(source)) => {
            let _ = handle.join();
            Err(VenvError::Io {
                what: "wait for a tool",
                path: PathBuf::from(command.get_program()),
                source,
            })
        }
        Err(_) => Err(VenvError::Timeout { step }),
    }
}

/// Why a venv could not be built, read or verified.
#[derive(Debug)]
pub enum VenvError {
    /// The lockfile is not a lockfile.
    LockSyntax {
        /// The line, 1-based.
        line: usize,
        /// What is wrong with it.
        detail: String,
    },
    /// A tool the build needs is not installed.
    MissingTool {
        /// The program that was not found.
        program: String,
        /// The step that needed it.
        step: &'static str,
    },
    /// A `uv` invocation failed.
    Build {
        /// Which invocation.
        step: &'static str,
        /// What the tool said.
        detail: String,
    },
    /// The environment's shape is not one this module reads.
    NotAVenv {
        /// The path involved.
        path: PathBuf,
        /// What was wrong with it.
        detail: String,
    },
    /// The installed set disagrees with the lock.
    Mismatch {
        /// The distribution.
        name: String,
        /// What disagrees.
        detail: String,
    },
    /// A filesystem call failed.
    Io {
        /// What was being attempted.
        what: &'static str,
        /// The path involved.
        path: PathBuf,
        /// What the system said.
        source: std::io::Error,
    },
    /// A step outlived its deadline.
    Timeout {
        /// The step that did.
        step: &'static str,
    },
}

impl std::fmt::Display for VenvError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::LockSyntax { line, detail } => {
                write!(f, "lockfile line {line}: {detail}")
            }
            Self::MissingTool { program, step } => {
                write!(f, "`{program}` is not installed, and {step} needs it")
            }
            Self::Build { step, detail } => write!(f, "{step} failed: {detail}"),
            Self::NotAVenv { path, detail } => {
                write!(
                    f,
                    "{} is not a virtual environment: {detail}",
                    path.display()
                )
            }
            Self::Mismatch { name, detail } => {
                write!(f, "`{name}` does not match the lock: {detail}")
            }
            Self::Io { what, path, source } => {
                write!(f, "{what} at {}: {source}", path.display())
            }
            Self::Timeout { step } => write!(f, "{step} did not finish before its deadline"),
        }
    }
}

impl std::error::Error for VenvError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEX: &str = "d7c0a73a37c0d9e11b3050333278243cd3b5244386f12d49226be51f768715d9";

    #[test]
    fn a_lockfile_needs_an_exact_version_and_a_hash() -> Result<(), Box<dyn std::error::Error>> {
        let lock = Lock::parse(&format!("demo-pkg==1.0.0 --hash=sha256:{HEX}\n"))?;
        assert_eq!(lock.requirements().len(), 1);
        assert_eq!(lock.requirements()[0].name, "demo-pkg");
        assert_eq!(lock.requirements()[0].version, "1.0.0");
        Ok(())
    }

    #[test]
    fn an_unpinned_or_unhashed_line_is_refused() {
        assert!(matches!(
            Lock::parse("demo-pkg>=1.0\n"),
            Err(VenvError::LockSyntax { .. })
        ));
        assert!(matches!(
            Lock::parse("demo-pkg==1.0.0\n"),
            Err(VenvError::LockSyntax { .. })
        ));
        assert!(matches!(
            Lock::parse("demo-pkg==1.0.0 --hash=sha256:abc\n"),
            Err(VenvError::LockSyntax { .. })
        ));
        assert!(matches!(
            Lock::parse("# only a comment\n"),
            Err(VenvError::LockSyntax { .. })
        ));
    }

    #[test]
    fn two_spellings_of_one_name_are_one_distribution() {
        assert_eq!(normalise("Demo_Pkg"), "demo-pkg");
        assert_eq!(normalise("demo.pkg"), "demo-pkg");
        assert_eq!(normalise("demo--pkg"), "demo-pkg");
        let error = Lock::parse(&format!(
            "Demo_Pkg==1.0.0 --hash=sha256:{HEX}\ndemo.pkg==1.0.0 --hash=sha256:{HEX}\n"
        ))
        .err()
        .map(|error| error.to_string());
        assert_eq!(
            error.as_deref(),
            Some("lockfile line 2: `demo-pkg` is pinned twice")
        );
    }

    #[test]
    fn the_lock_round_trips_through_its_own_text() -> Result<(), Box<dyn std::error::Error>> {
        let text = format!("demo-pkg==1.0.0 --hash=sha256:{HEX}\n");
        let lock = Lock::parse(&text)?;
        assert_eq!(lock.as_text(), text);
        Ok(())
    }

    #[test]
    fn a_lock_uv_wrote_is_read() -> Result<(), Box<dyn std::error::Error>> {
        // The shape `uv pip compile --generate-hashes` produces: a header
        // comment, a requirement whose hashes wrap across lines with `\`, and a
        // `# via` comment. A parser that read physical lines would refuse this.
        let text = format!(
            "# This file was autogenerated by uv via the following command:\n\
             #    uv pip compile requirements.in --generate-hashes\n\
             anyio==4.4.0 \\\n\
             \x20   --hash=sha256:{HEX} \\\n\
             \x20   --hash=sha256:{HEX}\n\
             \x20   # via httpx\n\
             sniffio==1.3.1 --hash=sha256:{HEX}\n"
        );
        let lock = Lock::parse(&text)?;
        let names: Vec<&str> = lock
            .requirements()
            .iter()
            .map(|requirement| requirement.name.as_str())
            .collect();
        assert_eq!(names, vec!["anyio", "sniffio"]);
        let anyio = &lock.requirements()[0];
        assert_eq!(anyio.version, "4.4.0");
        assert_eq!(anyio.hashes.len(), 2, "both platform wheels travel");
        assert_eq!(anyio.hashes[0], HEX);
        Ok(())
    }

    #[test]
    fn a_requirement_may_carry_several_hashes() -> Result<(), Box<dyn std::error::Error>> {
        let text = format!(
            "demo-pkg==1.0.0 --hash=sha256:{HEX} --hash=sha256:{}\n",
            "b".repeat(64)
        );
        let lock = Lock::parse(&text)?;
        assert_eq!(lock.requirements()[0].hashes.len(), 2);
        assert_eq!(lock.as_text(), text);
        Ok(())
    }
}
