// SPDX-License-Identifier: MIT OR Apache-2.0
//! A stand-in launcher that records the argv and environment it receives.

use crate::fixture::Fixture;
use replen_base::replen_sandbox::Launcher;

/// The stand-in for `replen-sandbox-exec`: skip the profile to its `--`, exec the
/// tail, and record the argv and the environment first.
///
/// The real launcher applies a landlock ruleset; this one only honours the argv
/// contract, which is the part `replen-mcp` writes. The environment is recorded with
/// `/usr/bin/env` by absolute path so the child needs no `PATH` to be recorded.
///
/// The script is **installed**, not written: [`replen_base::replen_testkit::executable::install`]
/// puts the bytes in a `.source` file nothing executes and lets `/bin/cp` create
/// the `0755` destination, so this process never holds the executed inode open
/// for writing. A `fs::write` here would be the H8.14 race - a sibling test
/// thread's `fork` inherits the writer and the `execve` fails with `ETXTBSY`.
///
/// It is installed under the launcher's own name, because that is the only name
/// [`replen_base::replen_sandbox::Launcher`] accepts.
///
/// # Errors
///
/// Returns the operating system's reason when the script cannot be installed.
pub fn recording_launcher(fixture: &Fixture) -> Result<Launcher, Box<dyn std::error::Error>> {
    let argv = fixture.join("child-argv");
    let env = fixture.join("child-env");
    let path = replen_base::replen_testkit::executable::install(
        fixture.path(),
        replen_base::replen_sandbox::LAUNCHER,
        &format!(
            "#!/bin/sh\n\
             : > '{argv}'\n\
             : > '{env}'\n\
             printf '%s\\n' \"$0\" >> '{argv}'\n\
             for arg in \"$@\"; do printf '%s\\n' \"$arg\" >> '{argv}'; done\n\
             /usr/bin/env > '{env}'\n\
             while [ \"$#\" -gt 0 ] && [ \"$1\" != \"--\" ]; do shift; done\n\
             [ \"$#\" -gt 0 ] && shift\n\
             exec \"$@\"\n",
            argv = argv.display(),
            env = env.display(),
        ),
    )?;
    Ok(Launcher::at(path)?)
}
