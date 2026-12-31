// SPDX-License-Identifier: MIT OR Apache-2.0
//! Tailored support for the `confinement` tests.

use automata_testkit::TempDir;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// A workspace with a readable file inside it and a readable secret outside it.
pub struct Fixture {
    dir: TempDir,
    /// The granted working directory.
    pub root: PathBuf,
    /// A sibling directory no grant covers.
    pub outside: PathBuf,
    /// A world-readable file in [`Fixture::outside`].
    pub secret: PathBuf,
}

impl Fixture {
    /// Build the tree.
    ///
    /// # Errors
    ///
    /// Returns the operating system's reason when a directory, a file or the
    /// symlink cannot be created.
    pub fn new() -> Result<Self, Box<dyn Error>> {
        let dir = TempDir::new("sandbox")?;
        let root = dir.join("root");
        let outside = dir.join("outside");
        std::fs::create_dir(&root)?;
        std::fs::create_dir(&outside)?;
        let secret = outside.join("secret.txt");
        std::fs::write(&secret, "a secret the ruleset must not reach\n")?;
        std::fs::write(root.join("inside.txt"), "inside the workspace\n")?;
        std::os::unix::fs::symlink(&secret, root.join("link-out"))?;
        Ok(Self {
            dir,
            root,
            outside,
            secret,
        })
    }

    /// The session directory, where the harness really puts it.
    ///
    /// `crates/automata-cli/src/run.rs` sets the state to `<root>/<marker>/sessions/<id>`,
    /// which is inside the workspace grant. A fixture that built the state as a
    /// sibling of the workspace would test a layout no caller uses, and would
    /// pass whatever the profile said about it.
    ///
    /// # Errors
    ///
    /// Returns the operating system's reason when the directory cannot be made.
    pub fn session(&self) -> Result<PathBuf, Box<dyn Error>> {
        let session = self
            .root
            .join(automata_sandbox::WORKSPACE_MARKER)
            .join("sessions/fixture");
        std::fs::create_dir_all(session.join("out"))?;
        Ok(session)
    }

    /// The fixture's own directory, above both trees.
    #[must_use]
    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    /// The profile the launcher is given, as argv.
    ///
    /// `off`, because that is what a kernel gets: the tests would rather find out
    /// here that a network mode cannot be honoured than in a session.
    #[must_use]
    pub fn profile(&self) -> Vec<String> {
        vec![
            "--cwd".to_owned(),
            self.root.display().to_string(),
            "--net".to_owned(),
            "off".to_owned(),
            "--rw".to_owned(),
            self.root.display().to_string(),
            "--ro".to_owned(),
            "/usr".to_owned(),
            "--rx".to_owned(),
            "/usr/bin".to_owned(),
            "--rx".to_owned(),
            "/usr/lib".to_owned(),
            "--ro".to_owned(),
            "/lib".to_owned(),
            "--ro".to_owned(),
            "/lib64".to_owned(),
            // The kernel profile grants its four devices read-write, and a
            // device ioctl is a right the ruleset handles: a profile without a
            // device would leave `FS_IOCTL_DEV` untested end to end.
            "--rw".to_owned(),
            "/dev/null".to_owned(),
        ]
    }

    /// The same profile with a different network mode.
    #[must_use]
    pub fn profile_with(&self, network: &str) -> Vec<String> {
        let mut args = self.profile();
        if let Some(index) = args.iter().position(|arg| arg == "--net")
            && let Some(slot) = args.get_mut(index + 1)
        {
            network.clone_into(slot);
        }
        args
    }
}

/// Run the launcher.
///
/// # Errors
///
/// Returns the operating system's reason when the binary cannot be started,
/// which is a broken build rather than a refusal.
pub fn run(args: &[String]) -> Result<Output, Box<dyn Error>> {
    let output = Command::new(env!("CARGO_BIN_EXE_automata-sandbox-exec"))
        .args(args)
        .output()?;
    Ok(output)
}

/// Run the launcher with one program after its `--`.
///
/// # Errors
///
/// As [`run`].
pub fn run_program(
    args: &[String],
    program: &str,
    rest: &[&str],
) -> Result<Output, Box<dyn Error>> {
    let mut command = args.to_vec();
    // A profile's argv already ends in its own `--`, because the launcher's
    // separator is the launcher's; the program follows it.
    if command.last().map(String::as_str) != Some("--") {
        command.push("--".to_owned());
    }
    command.push(program.to_owned());
    command.extend(rest.iter().map(|arg| (*arg).to_owned()));
    run(&command)
}

/// Run one probe.
///
/// # Errors
///
/// As [`run`].
pub fn probe(args: &[String], op: &str, target: &Path) -> Result<Output, Box<dyn Error>> {
    probe_spec(args, &format!("{op}:{}", target.display()))
}

/// Run one probe, with the `OP:TARGET` spec written out.
///
/// A network probe's target is `HOST:PORT` and a unix probe's is a socket path,
/// so neither is a [`Path`]; this is the door they come through.
///
/// # Errors
///
/// As [`run`].
pub fn probe_spec(args: &[String], spec: &str) -> Result<Output, Box<dyn Error>> {
    let mut command = args.to_vec();
    command.push("--probe".to_owned());
    command.push(spec.to_owned());
    run(&command)
}

/// Both streams, as text.
#[must_use]
pub fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// The outcome token a probe reported, or the whole first line when it is not
/// one of the three.
///
/// The probe's first line is `"{noun} of {target}[ ({ERRNO})] {outcome}: {detail}"`.
/// Taking the word before the first `": "` after the target is what makes the
/// assertion about the *outcome* rather than about the path the probe echoed:
/// `contains("denied")` was true of an allowed read whose path contained the
/// word, which is how two escape tests came to prove nothing.
#[must_use]
pub fn outcome(stdout: &str) -> String {
    let first = stdout.lines().next().unwrap_or_default();
    let head = first.split_once(": ").map_or(first, |(head, _)| head);
    head.rsplit(' ').next().unwrap_or_default().to_owned()
}

/// Assert that this host can confine a process.
///
/// Two refusals mean the tests below would prove nothing, and both are checked:
/// `--explain` refuses on a host without landlock, and a probe refuses when the
/// network mode cannot be honoured - `off` needs a user namespace, and a host
/// that forbids one has no namespace to prove. When either happens the test
/// **fails**: a skip here reported a pass it had not earned, and the gate -
/// `cargo test --quiet`, which captures `eprintln!` - went green on a host with
/// no coverage at all. A skip is not a pass.
///
/// # Panics
///
/// When the launcher reports that it cannot confine this process, or cannot be
/// started at all.
pub fn require_confinement(fixture: &Fixture) {
    let mut args = fixture.profile();
    args.push("--explain".to_owned());
    match run(&args) {
        Ok(output) if output.status.success() => {}
        Ok(output) => panic!(
            "this host cannot confine a process, so this test proves nothing and does not \
             pass; run the containment suite on a host with landlock: {}",
            text(&output.stderr)
        ),
        Err(error) => panic!("the launcher could not be started: {error}"),
    }
    // `--explain` stops before the network namespace, so the mode is checked
    // separately: a host without unprivileged user namespaces cannot honour
    // `off`, and every escape test would then fail on an empty report instead of
    // saying why.
    let inside = fixture.root.join("inside.txt");
    let output = probe(&fixture.profile(), "read", &inside)
        .unwrap_or_else(|error| panic!("the launcher could not be started: {error}"));
    assert!(
        output.status.code() != Some(2),
        "this host cannot honour `off`, so this test proves nothing and does not pass: {}",
        text(&output.stderr)
    );
}
