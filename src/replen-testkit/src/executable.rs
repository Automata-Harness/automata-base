//! Installing a fixture that a test will execute.
//!
//! A test that writes a program and then runs it is the shape that reddened
//! the gate in H8.14: `crates/replen-scip/src/indexer.rs` wrote a `0755` shell
//! script with [`std::fs::write`] and spawned it, and under the test binary's
//! own parallelism the spawn failed with `ETXTBSY` ("Text file busy").
//!
//! The writer is not the test thread that runs the file: `std::fs::write`
//! closes its descriptor before it returns, so by the time that thread calls
//! `execve` it holds nothing. The descriptor is inherited by a *child forked
//! by a sibling test thread* while the write was in flight, and that child
//! keeps the file open for writing until it reaches its own `exec`. Linux
//! refuses to execute a file that any process still holds open for writing,
//! so the exec on the other thread fails for a reason nothing in that test can
//! see.
//!
//! [`install`] removes the window by construction instead of waiting it out:
//! the bytes are written to a `.source` file that is never executed, `/bin/cp`
//! creates the destination as a child, and the child is reaped before this
//! function returns. The destination's inode is therefore never in this
//! process's descriptor table at any point, so no fork can leak a writer onto
//! it. The source may be inherited by a forked child; that is harmless,
//! because nothing ever executes it.
//!
//! This is the install pattern R2.6 added to `crates/replen-tools/src/proc.rs`,
//! shared here so a second crate does not re-invent it. The retry-on-`ETXTBSY`
//! alternative is a bounded deadline that treats the symptom; it is not needed
//! once the destination is created by another process.

use std::error::Error;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The installer the helper spawns.
///
/// Named rather than looked up on `PATH`, so a test's own environment cannot
/// change which program creates the fixture.
const CP: &str = "/bin/cp";

/// Write `body` at `directory/name` as an executable, and return its path.
///
/// The write to the `.source` file and the `cp` child are the whole point:
/// see the module documentation. The destination is `0755` by the time this
/// returns, and this process has never had it open for writing.
///
/// # Errors
///
/// Returns the operating system's reason when the source cannot be written,
/// `cp` cannot be started, `cp` exits non-zero, or the destination cannot be
/// made executable.
pub fn install(directory: &Path, name: &str, body: &str) -> Result<PathBuf, Box<dyn Error>> {
    let destination = directory.join(name);
    let source = directory.join(format!("{name}.source"));
    std::fs::write(&source, body)?;
    let copied = Command::new(CP).arg(&source).arg(&destination).output()?;
    if !copied.status.success() {
        return Err(format!(
            "{CP} could not install {}: {}",
            destination.display(),
            String::from_utf8_lossy(&copied.stderr).trim()
        )
        .into());
    }
    // After the child has exited and been reaped: the destination is whole,
    // and this process still has never opened it for writing.
    std::fs::set_permissions(&destination, std::fs::Permissions::from_mode(0o755))?;
    Ok(destination)
}

#[cfg(test)]
mod tests {
    use super::install;
    use crate::replen_testkit::TempDir;
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    #[test]
    fn an_installed_script_runs() -> Result<(), Box<dyn std::error::Error>> {
        let directory = TempDir::new("executable-runs")?;
        let path = install(&directory, "hello.sh", "#!/bin/sh\necho installed\n")?;
        let output = Command::new(&path).output()?;
        assert!(
            output.status.success(),
            "the installed script did not run: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(String::from_utf8(output.stdout)?, "installed\n");
        Ok(())
    }

    #[test]
    fn only_the_destination_is_executable() -> Result<(), Box<dyn std::error::Error>> {
        // The source is what a forked sibling may inherit a writer for, so it
        // must stay non-executable: the inherited descriptor is harmless only
        // as long as nothing ever runs the file it holds.
        let directory = TempDir::new("executable-source")?;
        let path = install(&directory, "run.sh", "#!/bin/sh\nexit 0\n")?;
        let source = directory.join("run.sh.source");
        assert!(source.exists(), "the source the cp child copied is missing");
        let source_mode = std::fs::metadata(&source)?.permissions().mode();
        assert_eq!(
            source_mode & 0o111,
            0,
            "the source must never be executable: {source_mode:o}"
        );
        let destination_mode = std::fs::metadata(&path)?.permissions().mode();
        assert_ne!(
            destination_mode & 0o111,
            0,
            "the destination must be executable: {destination_mode:o}"
        );
        Ok(())
    }

    #[test]
    fn a_failing_installer_is_reported() {
        // A directory that does not exist cannot receive the source, and the
        // helper must say so rather than returning a path that does not run.
        let directory = TempDir::new("executable-missing").map(|dir| dir.path().join("absent"));
        let directory = match directory {
            Ok(directory) => directory,
            Err(error) => panic!("the fixture root must be creatable: {error}"),
        };
        let installed = install(&directory, "run.sh", "#!/bin/sh\nexit 0\n");
        assert!(
            installed.is_err(),
            "installing into a missing directory reported a path"
        );
    }

    #[test]
    fn an_installer_that_cp_refuses_is_reported() -> Result<(), Box<dyn std::error::Error>> {
        // The test above never reaches the `cp` branch: its source write fails
        // first with ENOENT, so the child is never started. This one starts the
        // child and makes it refuse. The destination is an existing directory;
        // `cp` copies *into* a directory, so the file it would create is
        // `blocked/blocked.source`, and a directory at that name is something
        // `cp` will not overwrite. That refusal does not depend on a mode bit,
        // so it holds for a suite running as root as well.
        let directory = TempDir::new("executable-cp-refused")?;
        let destination = directory.join("blocked");
        std::fs::create_dir(&destination)?;
        std::fs::create_dir(destination.join("blocked.source"))?;
        let installed = install(&directory, "blocked", "#!/bin/sh\nexit 0\n");
        let error = match installed {
            Ok(path) => panic!(
                "cp refused the copy but the helper answered {}",
                path.display()
            ),
            Err(error) => error,
        };
        let message = error.to_string();
        assert!(
            message.contains("/bin/cp"),
            "the error must name the program that refused: {message}"
        );
        assert!(
            message.contains(&destination.display().to_string()),
            "the error must name the destination it could not install: {message}"
        );
        Ok(())
    }
}
