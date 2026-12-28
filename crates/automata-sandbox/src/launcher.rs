//! Where the sandbox launcher is.
//!
//! Three surfaces need the same answer: `automata doctor --sandbox` explains the
//! profile with it, `automata run` puts it in front of the interpreter, and the
//! daemon does the same for `automata serve` and the TUI. If they searched
//! separately they could disagree about which binary confines a cell, and the
//! one that found nothing could fall through to an unconfined kernel. So the
//! search is written once, here, and every caller refuses rather than falling
//! back.
//!
//! The order is the one an operator can predict:
//!
//! 1. `AUTOMATA_SANDBOX_EXEC`, because a test and an installed layout both need to
//!    name one binary without moving it;
//! 2. the directory of the running binary, which is where cargo puts the
//!    workspace's executables;
//! 3. `PATH`.
//!
//! A variable that is set and names nothing is a failure rather than a
//! fall-through: a typo silently using a different launcher is the class of
//! defect this lookup exists to catch. A lookup that finds nothing fails too,
//! and its message names the build command.
//!
//! Every candidate is held to the same three refusals [`Launcher::at`] makes,
//! not only when the type is constructed: the daemon and the CLI take this
//! answer as the head of a cell's argv without going through the type, so the
//! search applies the rules itself. The sibling and `PATH` candidates are
//! `directory.join(LAUNCHER)` and so carry the name by construction; the
//! `AUTOMATA_SANDBOX_EXEC` candidate has its name checked, because a variable naming
//! an executable called something else is the typo this lookup exists to catch.

use std::path::{Path, PathBuf};

/// The launcher a kernel profile is handed to.
pub const LAUNCHER: &str = "automata-sandbox-exec";

/// The launcher, as a value the crate that owns the ruleset hands out.
///
/// [`path`] answers "where is it" as a `PathBuf`, and a `PathBuf` is a value any
/// caller can type. This type is the same answer with the name attached: its
/// field is private, both constructors are here, and both refuse a file that is
/// not named [`LAUNCHER`] and executable. So a caller who needs to *say* which
/// program confines a cell - `automata-mcp`'s child spec, which puts it at the head of
/// an argv - takes this rather than a path it chose.
///
/// # What it checks, and what it does not
///
/// The **file name**, the **executable bit**, and that the path is the file
/// rather than a **symlink** to one. Not the inode: a file named
/// `automata-sandbox-exec` that applies no ruleset is accepted, because telling a
/// confinement from a program that prints its argv is not something a lookup
/// can do - `automata-sandbox-exec`'s own tests install one. So this type makes the
/// launcher a value the sandbox named, and it does not make the program on disk
/// trustworthy. Installing a file under that name is a deliberate act by
/// whoever can write the directory.
///
/// A symlink is refused for the same reason the name is checked: the name check
/// reads the *link's* name, and a link named `automata-sandbox-exec` can point at any
/// program on the host. One `ln -s /bin/sh automata-sandbox-exec` would then pass the
/// name and the executable bit while the program that runs is `sh`, which is the
/// one thing this type exists to prevent. A real file under that name is still
/// accepted: it is a file in a directory the operator can write, and that is the
/// act the type asks for.
///
/// # Why not `impl From<PathBuf>`
///
/// A conversion would be a constructor by another name, and the point is that
/// there is no silent one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launcher {
    path: PathBuf,
}

impl Launcher {
    /// The launcher this host has, found in the order [`path`] documents.
    ///
    /// # Errors
    ///
    /// Returns [`path`]'s message when nothing is found; both the search and
    /// this type refuse a candidate that is not named [`LAUNCHER`].
    pub fn resolve() -> Result<Launcher, String> {
        Launcher::at(path()?)
    }

    /// A launcher at a path the caller already resolved.
    ///
    /// For an installed layout, whose binary is not next to this one, and for a
    /// test, whose stand-in is a script. Both must name it [`LAUNCHER`].
    ///
    /// # Errors
    ///
    /// Returns a message naming the path and the rule it broke when the file is
    /// not named [`LAUNCHER`], is a symlink, is not a file, or is not
    /// executable.
    pub fn at(path: impl Into<PathBuf>) -> Result<Launcher, String> {
        let path = path.into();
        if path.file_name().is_none_or(|name| name != LAUNCHER) {
            return Err(format!(
                "{} is not named `{LAUNCHER}`; the program at the head of a cell's argv is \
                 the sandbox launcher, and a launcher under another name is a program that \
                 confines nothing",
                path.display()
            ));
        }
        if is_symlink(&path) {
            return Err(format!(
                "{} is a symlink, and the launcher must be the file itself; a link named \
                 `{LAUNCHER}` can point at any program, so the name is not the one that \
                 runs, and a launcher under another name confines nothing",
                path.display()
            ));
        }
        if !is_executable(&path) {
            return Err(format!(
                "{} is not an executable file; point this at `{LAUNCHER}`, or build it with \
                 `cargo build -p {LAUNCHER}`",
                path.display()
            ));
        }
        Ok(Launcher { path })
    }

    /// The path the launcher is at.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl AsRef<Path> for Launcher {
    fn as_ref(&self) -> &Path {
        &self.path
    }
}

/// Where `automata-sandbox-exec` is, in the order an operator can predict.
///
/// It refuses a **symlink** for the reason [`Launcher::at`] does: the daemon and
/// the CLI take the head of a cell's argv from this answer rather than
/// constructing a [`Launcher`], so a search that accepted a symlink would hand
/// them a path the type had already refused. One `ln -s /bin/sh
/// automata-sandbox-exec` in a directory on `PATH` would then be accepted here while
/// [`Launcher::at`] refused the identical path, which is the property this
/// lookup exists to keep.
///
/// The sibling and the `PATH` candidate are `directory.join(LAUNCHER)`, so they
/// carry the name by construction and the name check cannot fail for them.
/// `AUTOMATA_SANDBOX_EXEC` is checked for the file name first, then for the symlink
/// rule and the executable bit, so a variable naming an executable called
/// something else is refused here exactly as [`Launcher::at`] would refuse it -
/// the daemon and the CLI read this answer without constructing the type, and a
/// name check left one function away would be defeated the same way the symlink
/// check was.
///
/// # Errors
///
/// Returns a message naming what was tried when no launcher file is found, when
/// `AUTOMATA_SANDBOX_EXEC` names a file whose name is not [`LAUNCHER`], when
/// `AUTOMATA_SANDBOX_EXEC` names a symlink, and when `AUTOMATA_SANDBOX_EXEC` names a file
/// that is not executable.
pub fn path() -> Result<PathBuf, String> {
    let named = std::env::var_os("AUTOMATA_SANDBOX_EXEC").map(PathBuf::from);
    let sibling = std::env::current_exe().ok().and_then(|executable| {
        executable
            .parent()
            .map(|directory| directory.join(LAUNCHER))
    });
    search(
        named.as_deref(),
        sibling.as_deref(),
        std::env::var_os("PATH").as_deref(),
    )
}

/// The search itself, over the three values [`path`] reads.
///
/// Separated from the environment reads so a test can hand the search a `PATH`
/// and an `AUTOMATA_SANDBOX_EXEC` value without mutating the process environment:
/// edition 2024 makes writing it undefined behaviour when another thread may
/// read it, and a test suite is threads that read it. [`path`] is three reads
/// and this call; every decision is here.
fn search(
    named: Option<&Path>,
    sibling: Option<&Path>,
    path: Option<&std::ffi::OsStr>,
) -> Result<PathBuf, String> {
    if let Some(named) = named {
        if named.file_name().is_none_or(|name| name != LAUNCHER) {
            return Err(format!(
                "AUTOMATA_SANDBOX_EXEC names {}, which is not named `{LAUNCHER}`; the program at \
                 the head of a cell's argv is the sandbox launcher, and a launcher under \
                 another name confines nothing",
                named.display()
            ));
        }
        if is_launcher_file(named) {
            return Ok(named.to_path_buf());
        }
        if is_symlink(named) {
            return Err(format!(
                "AUTOMATA_SANDBOX_EXEC names {}, which is a symlink; the launcher must be the \
                 file itself, because a link named `{LAUNCHER}` can point at any program, \
                 so the name is not the one that runs",
                named.display()
            ));
        }
        return Err(format!(
            "AUTOMATA_SANDBOX_EXEC names {}, which is not an executable file; point it at \
             `{LAUNCHER}`, or unset it and build the launcher with `cargo build -p \
             automata-sandbox-exec`",
            named.display()
        ));
    }
    if let Some(sibling) = sibling
        && is_launcher_file(sibling)
    {
        return Ok(sibling.to_path_buf());
    }
    if let Some(path) = path {
        for directory in std::env::split_paths(path) {
            let candidate = directory.join(LAUNCHER);
            if is_launcher_file(&candidate) {
                return Ok(candidate);
            }
        }
    }
    Err(format!(
        "no {LAUNCHER} next to the running binary or on PATH, and AUTOMATA_SANDBOX_EXEC names \
         none; a symlink under that name is refused rather than followed, so the launcher \
         must be the file itself - build it with `cargo build -p automata-sandbox-exec`, then \
         rerun the command"
    ))
}

/// Whether a path is a launcher file: an executable that is not a symlink.
///
/// The two checks are one predicate because the search must refuse the symlink
/// [`Launcher::at`] refuses. [`is_executable`] follows a link, so a directory
/// holding only `automata-sandbox-exec -> /bin/sh` passes it; this predicate is what
/// stops the search from answering with a path the type would have refused.
/// The name is the third refusal and it is applied by the caller: the search
/// checks `AUTOMATA_SANDBOX_EXEC`'s name before asking this predicate, and the
/// sibling and `PATH` candidates carry it by construction.
fn is_launcher_file(path: &Path) -> bool {
    !is_symlink(path) && is_executable(path)
}

/// Whether a path is an executable file.
#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::metadata(path)
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

/// Whether a path is an executable file.
#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    path.is_file()
}

/// Whether the path itself is a symlink, rather than what it points at.
///
/// `fs::metadata` follows the link, which is why [`is_executable`] cannot answer
/// this: a link named `automata-sandbox-exec` pointing at `/bin/sh` looks like an
/// executable file under the launcher's name. `symlink_metadata` describes the
/// link.
fn is_symlink(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_symlink())
}

#[cfg(all(test, unix))]
mod tests {
    use std::error::Error;

    use automata_testkit::TempDir;

    use super::{LAUNCHER, search};

    /// The search refuses a symlink, through both of the inputs that reach it.
    ///
    /// The probe is a directory holding **only** `automata-sandbox-exec -> /bin/sh`.
    /// [`super::is_executable`] follows the link and answers yes, so a search
    /// that asked only that question returned the link - and
    /// `crates/automata-daemon/src/turn.rs` and `crates/automata-cli/src/capability.rs`
    /// put that answer at the head of a cell's argv without going through
    /// [`super::Launcher`], so the property the type exists for would be
    /// defeated one function over.
    ///
    /// Both inputs are checked because they are two branches: a directory on
    /// `PATH`, and the path `AUTOMATA_SANDBOX_EXEC` names. The real file that
    /// follows is the control - without it, a search that refused everything
    /// would pass this test.
    ///
    /// [`super::path`]'s three environment reads are deliberately not exercised:
    /// mutating the process environment is undefined behaviour in edition 2024
    /// once another thread may read it, and a test suite is threads that read
    /// it. So swapping the `AUTOMATA_SANDBOX_EXEC` and `PATH` arguments would leave
    /// this suite green; the reads are three lines of `var_os`, and every
    /// decision they feed is in [`super::search`], which is what this test drives.
    #[test]
    fn the_search_refuses_a_symlink_named_like_the_launcher() -> Result<(), Box<dyn Error>> {
        let scratch = TempDir::new("launcher-symlink")?;
        let link = scratch.join(LAUNCHER);
        std::os::unix::fs::symlink("/bin/sh", &link)?;

        let mut accepted = Vec::new();
        for (label, found) in [
            ("PATH", search(None, None, Some(scratch.path().as_os_str()))),
            (
                "AUTOMATA_SANDBOX_EXEC",
                search(Some(link.as_path()), None, None),
            ),
        ] {
            match found {
                Ok(path) => accepted.push(format!("{label}: {}", path.display())),
                Err(refused) => assert!(refused.contains("symlink"), "{label}: {refused}"),
            }
        }
        assert!(
            accepted.is_empty(),
            "the search accepted a symlink named `{LAUNCHER}`: {accepted:?}"
        );

        // The control: a real executable file under the launcher's name, in the
        // directory the link was refused in. Installed rather than written:
        // `fs::write` leaves a write descriptor a sibling test thread's `fork`
        // inherits, and the exec that follows then fails with `ETXTBSY`. The
        // installer copies from a `.source` file nothing executes, so the
        // destination's inode is never in this process's descriptor table.
        // See [`automata_testkit::executable`].
        std::fs::remove_file(&link)?;
        let installed =
            automata_testkit::executable::install(scratch.path(), LAUNCHER, "#!/bin/sh\nexit 0\n")?;
        assert_eq!(installed, link);
        assert_eq!(search(None, None, Some(scratch.path().as_os_str()))?, link);
        assert_eq!(search(Some(link.as_path()), None, None)?, link);
        Ok(())
    }

    /// The search refuses a named launcher under another name.
    ///
    /// `AUTOMATA_SANDBOX_EXEC` is the one candidate the search does not build by
    /// joining [`LAUNCHER`], so it is the one that can carry a different name.
    /// Before the name clause, `AUTOMATA_SANDBOX_EXEC=/usr/local/bin/automata` was
    /// answered as the launcher, and `crates/automata-daemon/src/turn.rs` and
    /// `crates/automata-cli/src/capability.rs` put that answer at the head of a
    /// cell's argv without going through [`super::Launcher`]: the typo class
    /// this search exists to catch ran cells unconfined. The name is now the
    /// search's own refusal, not one function away.
    ///
    /// The named-correct candidate and the two candidates the search builds still
    /// answer, so removing the clause reddens this test rather than being
    /// absorbed by a branch that carries the name by construction.
    #[test]
    fn the_search_refuses_a_named_launcher_with_the_wrong_name() -> Result<(), Box<dyn Error>> {
        let scratch = TempDir::new("launcher-name")?;
        let wrong = automata_testkit::executable::install(
            scratch.path(),
            "automata",
            "#!/bin/sh\nexit 0\n",
        )?;

        match search(Some(wrong.as_path()), None, None) {
            Ok(path) => panic!(
                "the search accepted a launcher under another name: {}",
                path.display()
            ),
            Err(refused) => {
                assert!(
                    refused.contains(&format!("not named `{LAUNCHER}`")),
                    "the refusal must name the rule: {refused}"
                );
                assert!(
                    refused.contains(&wrong.display().to_string()),
                    "the refusal must name the path: {refused}"
                );
            }
        }

        let correct =
            automata_testkit::executable::install(scratch.path(), LAUNCHER, "#!/bin/sh\nexit 0\n")?;
        assert_eq!(search(Some(correct.as_path()), None, None)?, correct);
        assert_eq!(search(None, Some(correct.as_path()), None)?, correct);
        assert_eq!(
            search(None, None, Some(scratch.path().as_os_str()))?,
            correct
        );
        Ok(())
    }
}
