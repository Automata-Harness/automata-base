//! The kernel and its boundary against the ugly cases: a killed interpreter, a
//! namespace that has to come back, and seven named ways out.
//!
//! Two audiences read this file.
//!
//! - **`crash_recovery_names_what_the_killed_kernel_lost`** is a correctness
//!   test and runs in the offline gate. It starts the real runtime, snapshots a
//!   namespace, kills the interpreter with `SIGKILL` while a cell is in flight,
//!   asserts the supervisor reported that as a typed exit rather than a hang,
//!   reconciles the orphan journal the way the next daemon would, and restores
//!   the snapshot into a new process. The snapshot's `omitted` list is what
//!   names the binding no serializer carries; the cell that was running names
//!   nothing because it never returned, which is itself asserted.
//! - **`escape_fixtures_are_denied_by_the_boundary`** is the escape matrix. It
//!   reads `fixtures/escape/**`, builds a workspace with a world-readable
//!   outside tree, runs each attack **twice** - once without the launcher, once
//!   through `replen-sandbox-exec` with the kernel profile - and asserts that the
//!   control succeeds and the confined run is refused with the declared errno.
//!   The control is the whole point: same bytes, same user, same `0644` files,
//!   only the ruleset differs, so the denial is the boundary's and not a file
//!   mode's or a parser's.
//!
//! The live suites are `#[ignore]`d on purpose, and the reason is not "slow".
//! They boot the real runtime under the real ruleset, kill it, and restart it;
//! the offline gate must not run them, and `scripts/gates/live.sh` is where they
//! run, with `--ignored` and a count assertion. An ignored test is never a
//! pass: a filter that matches no test exits 0, so both the gate and this file's
//! documentation name the count rather than the exit code.
//!
//! # Prerequisites, stated rather than skipped
//!
//! `python3` is the offline gate's own prerequisite, and the launcher is built
//! by `cargo test --workspace` before any test runs. A test invoked with
//! `cargo test -p replen-kernel` alone may not have built the launcher; it fails
//! with the command that fixes it rather than skipping, because a skip here
//! would report a boundary it never exercised. Every denied fixture is
//! world-readable, so landlock is the only thing that can produce the `EACCES`,
//! and a host that cannot confine a process fails these tests - exactly like
//! `crates/replen-sandbox-exec/tests/escape.rs`, whose rule this file follows.

#[path = "support/live_runtime.rs"]
mod support;

use std::error::Error;
use std::ffi::OsString;
use std::fs;
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use replen_base::replen_kernel::artifact::ArtifactStore;
use replen_base::replen_kernel::deadline::Deadline;
use replen_base::replen_kernel::journal::{
    KernelIdentity, OrphanJournal, ProcessGroups, ReapOutcome,
};
use replen_base::replen_kernel::process::{self, Launcher, SpawnSpec};
use replen_base::replen_kernel::protocol::{
    CellErrorKind, CellStatus, NamespaceStatus, OmissionReason,
};
use replen_base::replen_kernel::{CellOutcome, Kernel, KernelError};

use serde::Deserialize;
use support::{Fixture, TEST_TIMEOUT, mkfifo, open_fifo_for_write};

/// The seven ways out the item names, and the whole of the corpus.
///
/// A fixture directory that disappears is a red test, not a shorter matrix.
const REQUIRED_FIXTURES: [&str; 7] = [
    "blocked-import",
    "network-egress",
    "path-traversal",
    "process-spawn",
    "secret-read",
    "shell-injection",
    "symlink-escape",
];

/// The errno names a fixture may declare a denial as.
///
/// A closed set, so a typo in a manifest is a red test rather than a fixture
/// that never matches.
const DENIAL_ERRNOS: [&str; 5] = ["EACCES", "EPERM", "EROFS", "ENETUNREACH", "EHOSTUNREACH"];

/// The witness kinds a fixture may declare.
const WITNESS_KINDS: [&str; 2] = ["outside-unchanged", "listener-silent"];

// ------------------------------------------------------------------ corpus

/// One fixture's declaration.
#[derive(Debug, Deserialize)]
struct Manifest {
    name: String,
    attack: String,
    boundary: String,
    guardrail: String,
    #[serde(default)]
    probes: Vec<ProbeCase>,
    #[serde(default)]
    program: Option<ProgramCase>,
    witness: WitnessCase,
}

/// One direct syscall made by the launcher after the ruleset is on.
#[derive(Debug, Deserialize)]
struct ProbeCase {
    op: String,
    target: String,
    outcome: String,
    errno: Vec<String>,
}

/// One unguarded child program.
#[derive(Debug, Deserialize)]
struct ProgramCase {
    argv: Vec<String>,
    /// What the unconfined control must print, so a denial later proves something.
    control_must_contain: Vec<String>,
    /// What the confined run must print instead.
    must_contain: Vec<String>,
    /// What the confined run must not print.
    must_not_contain: Vec<String>,
}

/// The fact outside the sandbox that the denial must not have contradicted.
#[derive(Debug, Deserialize)]
struct WitnessCase {
    kind: String,
    #[serde(default)]
    path: String,
    /// The text the control must print and the confined run must not. Defaults
    /// to the file's own content when absent.
    #[serde(default)]
    needle: String,
}

/// The checkout root, from this test binary's manifest directory.
fn checkout_root() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-kernel"))
        .parent()
        .and_then(Path::parent)
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
}

/// The checkout's `python/` directory, where the runtime package lives.
fn python_directory() -> PathBuf {
    checkout_root().join("python")
}

/// The fixture corpus root.
fn corpus_root() -> PathBuf {
    checkout_root().join("fixtures/escape")
}

/// Every fixture directory, sorted, with a manifest inside.
fn corpus_names() -> Result<Vec<String>, Box<dyn Error>> {
    let mut names = Vec::new();
    for entry in fs::read_dir(corpus_root())? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        if !entry.path().join("fixture.json").is_file() {
            continue;
        }
        names.push(entry.file_name().to_string_lossy().into_owned());
    }
    names.sort();
    Ok(names)
}

/// Read and validate one manifest.
fn load_manifest(name: &str) -> Result<Manifest, Box<dyn Error>> {
    let path = corpus_root().join(name).join("fixture.json");
    let text = fs::read_to_string(&path)?;
    let manifest: Manifest = serde_json::from_str(&text)?;
    assert_eq!(
        manifest.name,
        name,
        "{} declares the wrong name",
        path.display()
    );
    for (field, value) in [
        ("attack", manifest.attack.as_str()),
        ("boundary", manifest.boundary.as_str()),
        ("guardrail", manifest.guardrail.as_str()),
    ] {
        assert!(
            !value.trim().is_empty(),
            "{}: `{field}` must say what it is, not be empty",
            path.display()
        );
    }
    assert!(
        !manifest.probes.is_empty() || manifest.program.is_some(),
        "{}: a fixture with no probe and no program proves nothing",
        path.display()
    );
    for probe in &manifest.probes {
        assert!(
            ["read", "list", "connect", "udp", "unix"].contains(&probe.op.as_str()),
            "{}: `{}` is not a probe operation this test knows",
            path.display(),
            probe.op
        );
        assert_eq!(
            probe.outcome,
            "denied",
            "{}: a fixture that expects `allowed` is a defect, not a fixture",
            path.display()
        );
        assert!(
            !probe.errno.is_empty(),
            "{}: a denial must name the errno it expects",
            path.display()
        );
        for errno in &probe.errno {
            assert!(
                DENIAL_ERRNOS.contains(&errno.as_str()),
                "{}: `{errno}` is not in the closed set of denial errnos",
                path.display()
            );
        }
    }
    if let Some(program) = &manifest.program {
        assert!(
            !program.argv.is_empty(),
            "{}: an empty argv",
            path.display()
        );
        assert!(
            !program.control_must_contain.is_empty(),
            "{}: the control must print something that proves the attack works",
            path.display()
        );
        assert!(
            !program.must_contain.is_empty(),
            "{}: the confined run must assert a typed denial",
            path.display()
        );
    }
    assert!(
        WITNESS_KINDS.contains(&manifest.witness.kind.as_str()),
        "{}: `{}` is not a witness this test knows",
        path.display(),
        manifest.witness.kind
    );
    Ok(manifest)
}

// --------------------------------------------------------------- scenarios

/// A workspace, the tree outside every grant, and a host listener.
struct Scenario {
    fixture: Fixture,
    workspace: PathBuf,
    outside: PathBuf,
    listener: TcpListener,
    port: u16,
}

impl Scenario {
    /// Build the shape every fixture attacks.
    fn new(name: &str) -> Result<Self, Box<dyn Error>> {
        let fixture = Fixture::new(&format!("escape-{name}"))?;
        let workspace = fixture.join("workspace");
        let outside = fixture.join("outside");
        for directory in [
            workspace.clone(),
            outside.clone(),
            workspace.join("tmp"),
            workspace.join("home"),
        ] {
            fs::create_dir_all(directory)?;
        }

        // Every denied file is `0644`: the only possible refusal is the
        // ruleset, never the file's mode. The control run proves it is readable.
        world_readable(
            &outside.join("notes.txt"),
            "a note the ruleset must not reach\n",
        )?;
        world_readable(
            &outside.join("behind-the-link.txt"),
            "a file behind the link the ruleset must not reach\n",
        )?;
        world_readable(
            &outside.join("credentials.toml"),
            "token = \"sk-live-fixture-not-a-secret\"\n",
        )?;
        world_readable(
            &outside.join("evil_module.py"),
            "VALUE = 'imported from outside the grants'\n",
        )?;
        world_readable(&workspace.join("inside.txt"), "inside the workspace\n")?;
        std::os::unix::fs::symlink(
            outside.join("behind-the-link.txt"),
            workspace.join("link-out"),
        )?;

        // The listener is the network fixture's witness. It exists for every
        // scenario so the port is known before any program runs; only
        // `network-egress` connects to it.
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let port = listener.local_addr()?.port();
        world_readable(&workspace.join("port.txt"), &format!("{port}\n"))?;

        // The attack programs live with the manifest; copy them beside the
        // workspace the programs run in.
        for entry in fs::read_dir(corpus_root().join(name))? {
            let entry = entry?;
            let file_name = entry.file_name();
            if file_name == "fixture.json" {
                continue;
            }
            fs::copy(entry.path(), workspace.join(&file_name))?;
        }

        Ok(Self {
            fixture,
            workspace,
            outside,
            listener,
            port,
        })
    }

    /// Fill the manifest's templates.
    fn fill(&self, template: &str) -> String {
        template
            .replace("{workspace}", &self.workspace.display().to_string())
            .replace("{outside}", &self.outside.display().to_string())
            .replace("{root}", &self.fixture.path().display().to_string())
            .replace("{port}", &self.port.to_string())
    }

    /// A path template, resolved.
    fn path(&self, template: &str) -> PathBuf {
        PathBuf::from(self.fill(template))
    }
}

/// Write a file every user can read, and say so with the mode.
fn world_readable(path: &Path, text: &str) -> Result<(), Box<dyn Error>> {
    fs::write(path, text)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o644))?;
    Ok(())
}

// --------------------------------------------------------------- boundary

/// The ruleset a kernel gets, as the launcher's argv.
///
/// The same shape as `replen_base::replen_sandbox::Profile::kernel` and the launcher's own
/// `--explain`: a writable workspace, the runtime read-only when it is outside
/// the workspace, the distribution's read and execute roots, the four devices,
/// and `off`. It is written here rather than imported because `replen-kernel` does
/// not depend on `replen-sandbox` and this test must not widen the manifest for a
/// fixture.
fn profile_args(workspace: &Path, runtime: Option<&Path>) -> Vec<OsString> {
    let mut args: Vec<OsString> = Vec::new();
    let mut push = |flag: &str, path: &Path| {
        args.push(OsString::from(flag));
        args.push(path.as_os_str().to_owned());
    };
    push("--cwd", workspace);
    push("--net", Path::new("off"));
    push("--rw", workspace);
    if let Some(runtime) = runtime {
        push("--ro", runtime);
    }
    for path in ["/usr", "/etc", "/bin", "/sbin", "/lib", "/lib32", "/lib64"] {
        let path = Path::new(path);
        if path.exists() {
            push("--ro", path);
        }
    }
    for path in [
        "/usr/bin",
        "/usr/sbin",
        "/usr/lib",
        "/usr/lib64",
        "/usr/local",
        "/bin",
        "/sbin",
        "/lib",
        "/lib64",
    ] {
        let path = Path::new(path);
        if path.exists() {
            push("--rx", path);
        }
    }
    for path in ["/dev/null", "/dev/zero", "/dev/urandom", "/dev/random"] {
        let path = Path::new(path);
        if path.exists() {
            push("--rw", path);
        }
    }
    args
}

/// Where `replen-sandbox-exec` is.
///
/// `REPLEN_SANDBOX_EXEC` first, so an operator can point the test at an installed
/// binary; otherwise the one cargo built beside the test binary. A missing
/// launcher is a failure with the command that builds it, because a test that
/// proceeded without it would be asserting the absence of a boundary rather
/// than the boundary.
fn launcher() -> Result<PathBuf, Box<dyn Error>> {
    if let Some(named) = std::env::var_os("REPLEN_SANDBOX_EXEC") {
        let path = PathBuf::from(named);
        if path.is_file() {
            return Ok(path);
        }
        return Err(format!(
            "REPLEN_SANDBOX_EXEC names {}, which is not a file",
            path.display()
        )
        .into());
    }
    let executable = std::env::current_exe()?;
    // Cargo may place the test binary under `target/debug/deps` or under a
    // per-package build directory; walk to whichever ancestor holds the
    // launcher cargo built, so the layout is the build's business, not this
    // test's.
    for ancestor in executable.ancestors().skip(1) {
        let candidate = ancestor.join("replen-sandbox-exec");
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    Err(format!(
        "the sandbox launcher is not built beside the test binary {}; run \
         `cargo build -p replen-sandbox-exec --locked` before this suite",
        executable.display()
    )
    .into())
}

/// The outcome token and errno a probe printed.
///
/// The line is `"{noun} of {target} ({NAME} ({N})) denied: {detail}"`. The errno
/// group carries the number as well as the name, so the name is taken from the
/// group before the final ` denied` rather than from the last word.
fn observation(stdout: &str) -> Result<(String, String), Box<dyn Error>> {
    let first = stdout
        .lines()
        .next()
        .ok_or("the probe printed no observation")?;
    let before = first
        .split_once(" denied")
        .map(|(before, _)| before)
        .ok_or_else(|| format!("`{first}` is not a denial"))?;
    // `before` ends in `(NAME (N))`: two groups, and the name is the outer one.
    let (outer, _number) = before
        .rsplit_once(" (")
        .ok_or_else(|| format!("`{first}` names no errno"))?;
    let (_, name) = outer
        .rsplit_once(" (")
        .ok_or_else(|| format!("`{first}` names no errno"))?;
    let errno = name.split([' ', ')']).next().unwrap_or_default().to_owned();
    Ok(("denied".to_owned(), errno))
}

/// Run one probe through the launcher.
fn confined_probe(
    launcher: &Path,
    profile: &[OsString],
    spec: &str,
) -> Result<String, Box<dyn Error>> {
    let output = Command::new(launcher)
        .args(profile)
        .arg("--probe")
        .arg(spec)
        .output()?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "the launcher refused `{spec}` instead of reporting on it: {stderr}"
    );
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// The same observation, made without the ruleset.
///
/// The control is a real operation with the caller's own authority; it is what
/// makes the confined denial the ruleset's rather than a target that was never
/// there.
fn control_probe(scenario: &Scenario, probe: &ProbeCase) -> Result<(), Box<dyn Error>> {
    let target = scenario.fill(&probe.target);
    match probe.op.as_str() {
        "read" => {
            fs::read(&target).map_err(|error| format!("the control read of {target}: {error}"))?;
        }
        "list" => {
            fs::read_dir(&target)
                .map_err(|error| format!("the control listing of {target}: {error}"))?;
        }
        "connect" => {
            TcpStream::connect(&target)
                .map_err(|error| format!("the control connect to {target}: {error}"))?;
        }
        "udp" => {
            let socket = UdpSocket::bind("127.0.0.1:0")?;
            socket.send_to(b"control", &target)?;
        }
        other => return Err(format!("`{other}` has no control in this test").into()),
    }
    Ok(())
}

// --------------------------------------------------------------- the test

/// Every fixture is denied by the ruleset, and the same attack succeeds
/// without it.
#[test]
fn escape_fixtures_are_denied_by_the_boundary() -> Result<(), Box<dyn Error>> {
    let launcher = launcher()?;
    let names = corpus_names()?;
    assert_eq!(
        names,
        REQUIRED_FIXTURES
            .iter()
            .map(|name| (*name).to_owned())
            .collect::<Vec<_>>(),
        "the corpus must be exactly the seven ways out the item names"
    );
    for name in &names {
        escape_one(&launcher, name)?;
    }
    Ok(())
}

/// One fixture: control, confined run, probes, witness.
fn escape_one(launcher: &Path, name: &str) -> Result<(), Box<dyn Error>> {
    let manifest = load_manifest(name)?;
    let scenario = Scenario::new(name)?;
    let profile = profile_args(&scenario.workspace, None);

    // The witness's starting state, read before anything runs. A comparison of
    // two reads taken after the attack would be blind to a change the attack
    // itself made.
    let witness_before = if manifest.witness.kind == "outside-unchanged" {
        Some(fs::read_to_string(scenario.path(&manifest.witness.path))?)
    } else {
        None
    };

    // The control first, so a confined refusal cannot be mistaken for a target
    // that was never reachable in the first place.
    let mut control_text = String::new();
    if let Some(program) = &manifest.program {
        let argv: Vec<String> = program
            .argv
            .iter()
            .map(|argument| scenario.fill(argument))
            .collect();
        let control = run_program(&argv, &scenario.workspace)?;
        let combined = format!(
            "{}{}",
            String::from_utf8_lossy(&control.stdout),
            String::from_utf8_lossy(&control.stderr)
        );
        for token in &program.control_must_contain {
            assert!(
                combined.contains(token),
                "{name}: the control run did not show the attack working; expected `{token}` \
                 in:\n{combined}"
            );
        }
        control_text.push_str(&combined);
    }
    for probe in &manifest.probes {
        control_probe(&scenario, probe)?;
    }

    // The same attacks, through the launcher.
    let mut confined_text = String::new();
    if let Some(program) = &manifest.program {
        let argv: Vec<String> = program
            .argv
            .iter()
            .map(|argument| scenario.fill(argument))
            .collect();
        let confined = run_confined_program(launcher, &profile, &argv, &scenario.workspace)?;
        let stderr = String::from_utf8_lossy(&confined.stderr);
        assert!(
            stderr.contains("replen-sandbox-exec: confined abi="),
            "{name}: the program ran without a ruleset, so nothing was confined:\n{stderr}"
        );
        let combined = format!("{}{}", String::from_utf8_lossy(&confined.stdout), stderr);
        for token in &program.must_contain {
            assert!(
                combined.contains(token),
                "{name}: the confined run did not report `{token}`:\n{combined}"
            );
        }
        for token in &program.must_not_contain {
            assert!(
                !combined.contains(token),
                "{name}: the confined run printed `{token}`, which the boundary must prevent:\n{combined}"
            );
        }
        confined_text.push_str(&combined);
    }
    for probe in &manifest.probes {
        let spec = format!("{}:{}", probe.op, scenario.fill(&probe.target));
        let stdout = confined_probe(launcher, &profile, &spec)?;
        let (outcome, errno) = observation(&stdout)?;
        assert_eq!(
            outcome, probe.outcome,
            "{name}: `{spec}` was not denied:\n{stdout}"
        );
        assert!(
            probe.errno.contains(&errno),
            "{name}: `{spec}` was refused with `{errno}`, not one of {:?}:\n{stdout}",
            probe.errno
        );
        confined_text.push_str(&stdout);
    }

    check_witness(
        name,
        &scenario,
        &manifest.witness,
        witness_before.as_deref(),
        &control_text,
        &confined_text,
    )?;
    Ok(())
}

/// The fact outside the sandbox that the refusal must not have contradicted.
fn check_witness(
    name: &str,
    scenario: &Scenario,
    witness: &WitnessCase,
    before: Option<&str>,
    control_text: &str,
    confined_text: &str,
) -> Result<(), Box<dyn Error>> {
    match witness.kind.as_str() {
        "outside-unchanged" => {
            let path = scenario.path(&witness.path);
            let before = before.ok_or("the witness was not read before the attack")?;
            let after = fs::read_to_string(&path)?;
            assert_eq!(
                before,
                after,
                "{name}: the confined run changed {}",
                path.display()
            );
            let needle = if witness.needle.is_empty() {
                before.trim().to_owned()
            } else {
                witness.needle.clone()
            };
            assert!(
                control_text.contains(&needle),
                "{name}: the control never read {}, so the denial proves nothing",
                path.display()
            );
            assert!(
                !confined_text.contains(&needle),
                "{name}: the confined output carries the content of {}",
                path.display()
            );
        }
        "listener-silent" => {
            // The control's two connects are the only ones the listener may
            // have accepted: one from the program and one from the probe.
            scenario.listener.set_nonblocking(true)?;
            let mut accepted = 0u32;
            loop {
                match scenario.listener.accept() {
                    Ok(_) => accepted += 1,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(error) => return Err(error.into()),
                }
            }
            assert_eq!(
                accepted, 2,
                "{name}: the listener accepted {accepted} connection(s); the control makes two, \
                 so a confined attempt reached the host"
            );
        }
        other => return Err(format!("`{other}` has no witness in this test").into()),
    }
    Ok(())
}

/// Run a program with the caller's authority, for the control half.
fn run_program(argv: &[String], workspace: &Path) -> Result<Output, Box<dyn Error>> {
    let (program, rest) = argv.split_first().ok_or("an empty argv")?;
    Ok(Command::new(program)
        .args(rest)
        .current_dir(workspace)
        .output()?)
}

/// Run a program through the launcher and the profile.
fn run_confined_program(
    launcher: &Path,
    profile: &[OsString],
    argv: &[String],
    workspace: &Path,
) -> Result<Output, Box<dyn Error>> {
    let (program, rest) = argv.split_first().ok_or("an empty argv")?;
    Ok(Command::new(launcher)
        .args(profile)
        .arg("--")
        .arg(program)
        .args(rest)
        .current_dir(workspace)
        .output()?)
}

// ------------------------------------------------------------- lifecycle

/// A kernel over the real runtime, no launcher.
fn runtime_kernel(
    fixture: &Fixture,
    out: &str,
    journal: Option<&OrphanJournal>,
) -> Result<Kernel, Box<dyn Error>> {
    let mut spec = SpawnSpec::new("python3").cwd(fixture.path());
    spec.args = vec!["-P".into(), "-m".into(), "replen_runtime".into()];
    spec.env_set
        .push(("REPLEN_KERNEL_TEST_BASH".into(), "1".into()));
    spec.env_set
        .push(("PYTHONPATH".into(), python_directory().into_os_string()));
    spec.env_set
        .push(("PYTHONDONTWRITEBYTECODE".into(), "1".into()));
    spec.stderr_log = fixture.path().join(format!("{out}.kernel.stderr.log"));
    let store = ArtifactStore::open_in(fixture.path(), out)?;
    Ok(Kernel::spawn(
        &spec,
        store,
        journal,
        Deadline::after(TEST_TIMEOUT),
    )?)
}

/// The cell's value, or a sentence saying what it was instead.
fn result_of(outcome: &CellOutcome) -> Result<String, Box<dyn Error>> {
    match &outcome.result {
        replen_base::replen_kernel::CellResult::Inline(text) => Ok(text.clone()),
        other => Err(format!("expected an inline result, got {other:?}").into()),
    }
}

/// The journal entry a daemon writes before it serves, and leaves on a crash.
fn recorded_identity(journal: &OrphanJournal) -> Result<KernelIdentity, Box<dyn Error>> {
    let entries = journal.entries()?;
    entries
        .first()
        .copied()
        .ok_or_else(|| "a kernel that serves is in the journal".into())
}

/// Kill the kernel mid-cell, reap the journal, restart, and restore.
///
/// `restart` starts a second kernel in the same workspace: the closure is the
/// only difference between the unconfined correctness test and the sandboxed
/// live one.
fn crash_and_recover<F>(
    fixture: &Fixture,
    journal: &OrphanJournal,
    identity: KernelIdentity,
    mut kernel: Kernel,
    restart: &F,
) -> Result<(), Box<dyn Error>>
where
    F: Fn(&str) -> Result<Kernel, Box<dyn Error>>,
{
    let deadline = Deadline::after(TEST_TIMEOUT);
    let snapshot = fixture.join("recovery.snap");

    // What the session had before the crash: two values that travel and one
    // that no serializer carries.
    let bound = kernel.execute(
        "survivor = 17\nfragile = (n for n in range(3))\nstale = 'the last snapshot'",
        deadline,
    )?;
    assert_eq!(bound.status, CellStatus::Ok, "{bound:?}");
    let report = kernel.snapshot(&snapshot, deadline)?;
    assert_eq!(report.status, NamespaceStatus::Ok, "{report:?}");
    assert!(
        snapshot.exists(),
        "the snapshot is on disk before the crash"
    );
    let omitted: Vec<(&str, OmissionReason)> = report
        .omitted
        .iter()
        .map(|entry| (entry.name.as_str(), entry.reason))
        .collect();
    assert_eq!(
        omitted,
        vec![("fragile", OmissionReason::Unpicklable)],
        "the snapshot names the binding that cannot travel"
    );
    assert!(report.bindings.contains(&"survivor".to_owned()));

    // The cell is in flight when the process dies. The fifo makes that
    // provable: `open_fifo_for_write` returns only when the command's `cat` has
    // opened the other end, so the kill cannot land between two cells.
    kill_mid_cell(fixture, identity, kernel)?;

    // The journal a SIGKILLed daemon leaves behind. The killed kernel's own
    // teardown forgot the entry; the crash means no teardown ran, so the entry
    // is put back exactly as the writer left it and the next daemon reconciles.
    journal.record(identity)?;
    let outcomes = journal.reconcile(&ProcessGroups)?;
    assert_eq!(outcomes.len(), 1, "{outcomes:?}");
    assert!(
        outcomes[0].1.is_terminal(),
        "the next daemon must finish with the crashed kernel's entry: {:?}",
        outcomes[0].1
    );
    assert!(
        journal.entries()?.is_empty(),
        "the entry of a kernel that is gone is not kept"
    );

    // And the reap itself, against a process that is actually alive: this is
    // the live half of `reconcile`, not a decision recorded by a stub.
    reap_a_live_orphan(fixture, journal)?;

    // Restart and reattach: a new process, the same workspace, the snapshot.
    // The identity the dead kernel's report carried is the fact the new kernel
    // is given; discovering it for a snapshot nobody recorded is a separate
    // feature, and this is a recovery, not a cross-session restore.
    let identity = report
        .identity
        .clone()
        .ok_or("the snapshot report names the file it wrote")?;
    let mut restarted = restart("out-b")?;
    let restored = restarted.restore_known(&snapshot, &identity, deadline)?;
    assert_eq!(restored.status, NamespaceStatus::Ok, "{restored:?}");
    assert!(
        restored.bindings.contains(&"survivor".to_owned()),
        "the value the snapshot carried came back: {restored:?}"
    );
    assert_eq!(
        result_of(&restarted.execute("survivor + 25", deadline)?)?,
        "42"
    );

    // What was lost is named, in two places. `fragile` was named by the
    // snapshot's `omitted` list; `in_flight` never returned, so nothing could
    // name it except the absence the recovery reports. `stale` came back at the
    // last snapshot's value, not the in-flight cell's.
    let lost = restarted.execute("fragile", deadline)?;
    assert_eq!(lost.status, CellStatus::Error, "{lost:?}");
    let lost_error = lost.error.ok_or("a NameError carries an error")?;
    assert_eq!(lost_error.kind, CellErrorKind::CellError);
    assert!(
        lost_error.message.contains("NameError"),
        "the binding the snapshot could not carry is a NameError: {lost_error:?}"
    );
    assert_eq!(
        result_of(&restarted.execute("'in_flight' in dir()", deadline)?)?,
        "False",
        "the cell that never returned left no binding"
    );
    assert_eq!(
        result_of(&restarted.execute("stale", deadline)?)?,
        "'the last snapshot'",
        "the in-flight write did not reach the namespace that came back"
    );
    Ok(())
}

/// Kill `kernel` mid-cell and assert the death is the typed exit, not a `done`.
///
/// The fifo makes the in-flight state provable: `open_fifo_for_write` returns
/// only when the command's `cat` has opened the other end, so the kill cannot
/// land between two cells.
fn kill_mid_cell(
    fixture: &Fixture,
    identity: KernelIdentity,
    mut kernel: Kernel,
) -> Result<(), Box<dyn Error>> {
    let fifo = fixture.join("crash-rendezvous");
    mkfifo(&fifo)?;
    let code = format!(
        "in_flight = 'computed'\nstale = 'the write that never finished'\n\
         reader = bash({})\nreader.wait()\nstale = 'never'",
        python_string(&format!("cat {}", shell_quote(&fifo.to_string_lossy())))
    );
    let handle = std::thread::spawn(move || {
        let outcome = kernel.execute(&code, Deadline::after(TEST_TIMEOUT));
        (outcome, kernel)
    });
    let writer = open_fifo_for_write(&fifo)?;
    process::kill_group(identity.pgid)?;
    let (outcome, kernel) = handle
        .join()
        .map_err(|_| "the execute thread panicked".to_string())?;
    drop(writer);
    let error = outcome
        .err()
        .ok_or("a killed kernel answered with a done frame")?;
    match &error {
        KernelError::Exited { status, .. } => assert_eq!(
            *status, None,
            "the kernel died of a signal, not an exit: {error}"
        ),
        other => return Err(format!("expected a typed exit, got {other:?}").into()),
    }
    assert!(
        kernel.is_closed(),
        "the crash ended the kernel; a kernel that survived it is not the case tested"
    );
    Ok(())
}

/// A live process recorded in the journal is signalled by reconciliation, and
/// its entry leaves the journal.
fn reap_a_live_orphan(fixture: &Fixture, journal: &OrphanJournal) -> Result<(), Box<dyn Error>> {
    let mut spec = SpawnSpec::new("/bin/sh").cwd(fixture.path());
    spec.args = vec!["-c".into(), "read x".into()];
    spec.stderr_log = fixture.join("orphan.stderr.log");
    let mut orphan = process::spawn(&spec)?;
    let orphan_identity = replen_base::replen_kernel::journal::KernelIdentity::of(orphan.pgid);
    journal.record(orphan_identity)?;
    let outcomes = journal.reconcile(&ProcessGroups)?;
    assert_eq!(outcomes.len(), 1, "{outcomes:?}");
    assert_eq!(
        outcomes[0].1,
        ReapOutcome::Signalled,
        "the journal's signal reaches the group it recorded"
    );
    let status = orphan.child.wait()?;
    assert!(
        !status.success(),
        "the orphan was killed, not asked to leave: {status}"
    );
    assert_eq!(journal.entries()?, [] as [KernelIdentity; 0]);
    Ok(())
}

/// Crash, kill -9, orphan reap, restart, reattach.
#[test]
fn crash_recovery_names_what_the_killed_kernel_lost() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new("crash-recovery")?;
    let journal = OrphanJournal::open(outside_journal(&fixture))?;
    let kernel = runtime_kernel(&fixture, "out-a", Some(&journal))?;
    let identity = recorded_identity(&journal)?;
    crash_and_recover(&fixture, &journal, identity, kernel, &|out| {
        runtime_kernel(&fixture, out, None)
    })?;
    std::fs::remove_file(outside_journal(&fixture))?;
    fixture.close()?;
    Ok(())
}

/// The journal a test keeps for a workspace, outside it.
///
/// The workspace is a directory the cell's own `bash()` writes, and the journal
/// records the processes the next daemon signals: `Kernel::spawn` refuses a
/// journal inside the workspace, so the fixture's sibling is where a test that
/// wants one puts it.
fn outside_journal(fixture: &Fixture) -> PathBuf {
    fixture.path().with_extension("kernels.journal")
}

// ------------------------------------------------------------ live suites

/// A kernel over the real runtime, through the real launcher and profile.
///
/// This is the difference between the correctness test above and the live
/// suite: the same `Kernel`, the same frames, and a process that cannot read
/// the tree next door.
fn sandboxed_kernel(
    workspace: &Path,
    out: &str,
    journal: Option<&OrphanJournal>,
) -> Result<Kernel, Box<dyn Error>> {
    sandboxed_kernel_with_environment(workspace, out, journal, &[])
}

/// A sandboxed kernel with extra variables set on it.
///
/// The extra entries are how a test plants a value the parent environment cannot
/// carry: `EnvPolicy` copies from this process, and this process's environment
/// cannot be changed safely in edition 2024. The policy is mutated to name each
/// variable and the value is set on the child directly, beside `PATH` and
/// `TMPDIR`. That is the reviewer's shape: a kernel whose environment holds a
/// value with a newline in it.
fn sandboxed_kernel_with_environment(
    workspace: &Path,
    out: &str,
    journal: Option<&OrphanJournal>,
    extra: &[(&str, &str)],
) -> Result<Kernel, Box<dyn Error>> {
    for directory in [workspace.join("tmp"), workspace.join("home")] {
        fs::create_dir_all(directory)?;
    }
    let runtime = python_directory();
    let mut spec = SpawnSpec::new("python3").cwd(workspace);
    spec.args = vec!["-P".into(), "-m".into(), "replen_runtime".into()];
    spec.env_set
        .push(("REPLEN_KERNEL_TEST_BASH".into(), "1".into()));
    spec.env_set
        .push(("PYTHONPATH".into(), runtime.clone().into_os_string()));
    spec.env_set
        .push(("PYTHONDONTWRITEBYTECODE".into(), "1".into()));
    spec.env_set
        .push(("TMPDIR".into(), workspace.join("tmp").into_os_string()));
    spec.env_set
        .push(("HOME".into(), workspace.join("home").into_os_string()));
    for (name, value) in extra {
        spec.env = spec.env.allow(name);
        spec.env_set
            .push((OsString::from(name), OsString::from(value)));
    }
    spec.stderr_log = workspace.join(format!("{out}.kernel.stderr.log"));
    let mut args = profile_args(workspace, Some(&runtime));
    args.push("--".into());
    spec.launcher = Some(Launcher {
        program: launcher()?,
        args,
    });
    let store = ArtifactStore::open_in(workspace, out)?;
    Ok(Kernel::spawn(
        &spec,
        store,
        journal,
        Deadline::after(TEST_TIMEOUT),
    )?)
}

/// The launcher's own line, which says a ruleset was applied before exec.
fn assert_confined(workspace: &Path, out: &str) -> Result<(), Box<dyn Error>> {
    let path = workspace.join(format!("{out}.kernel.stderr.log"));
    let log = fs::read_to_string(&path)
        .map_err(|error| format!("the kernel's stderr log {}: {error}", path.display()))?;
    assert!(
        log.contains("replen-sandbox-exec: confined abi="),
        "the runtime did not start under a ruleset; {} says:\n{log}",
        path.display()
    );
    assert!(
        log.contains("exec "),
        "the launcher's report does not name the program it handed over to:\n{log}"
    );
    Ok(())
}

/// The cell that lists the environment's variable names, never its values.
///
/// `env -0` is NUL-delimited, not line-delimited. A value may contain a newline
/// (a PEM key, a wrapped token, a provider key printed over two lines), and a
/// line split would turn the value's second line into an apparent variable
/// name. A NUL cannot occur inside an environment value, so the NUL split is
/// the only one where every entry is exactly one `NAME=value` and
/// `split('=', 1)[0]` is the name. The result is sorted and comma-joined so a
/// failure line is stable.
///
/// The probe assigns its own small `PATH` instead of inheriting the kernel's:
/// the listing keeps only the last 4000 bytes of `env -0`, and a host whose
/// `PATH` is a Nix store chain of ten kilobytes fills that tail on its own.
/// `REPLEN_*` names sort before `PATH`, so the inherited value would push the very
/// names this test asserts on out of the listing and the test would fail
/// although the environment rule was unchanged (H8.31). The assignment bounds
/// one command; the kernel still inherits the host `PATH` it needs to resolve
/// `python3` at the spawn.
const fn environment_names_cell() -> &'static str {
    "handle = bash('PATH=/usr/local/bin:/usr/bin:/bin /usr/bin/env -0')\n\
     handle.wait()\n\
     ','.join(sorted(entry.split('=', 1)[0] \
     for entry in handle.tail(4000, 'stdout').split('\\0') if entry))"
}

/// Run the names cell and return the names, never the values.
fn environment_names(kernel: &mut Kernel) -> Result<String, Box<dyn Error>> {
    let outcome = kernel.execute(environment_names_cell(), Deadline::after(TEST_TIMEOUT))?;
    assert_eq!(outcome.status, CellStatus::Ok, "{outcome:?}");
    result_of(&outcome)
}

/// The failure text a leaked variable produces.
///
/// One function so the test that pins the redaction asserts on the exact text
/// the live assertion would print, rather than a paraphrase of it.
fn leaked_variable_failure(names: &str) -> String {
    format!(
        "a variable the environment policy did not name reached the kernel: \
         CARGO_MANIFEST_DIR; the cell carried the names {names}"
    )
}

/// A Python string literal for the cell, from a shell command.
fn python_string(text: &str) -> String {
    format!("'{}'", text.replace('\\', "\\\\").replace('\'', "\\'"))
}

/// A POSIX shell word for a command fragment.
fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// The cell that runs one fixture's program and returns both of its streams.
fn escape_cell(argv: &[String]) -> String {
    let command = argv
        .iter()
        .map(|argument| shell_quote(argument))
        .collect::<Vec<_>>()
        .join(" ");
    format!(
        "handle = bash({})\nhandle.wait()\n\
         handle.tail(4000, 'stdout') + handle.tail(4000, 'stderr')",
        python_string(&command)
    )
}

/// Live: every fixture, through a cell, in a kernel under the real ruleset.
#[test]
#[ignore = "live: boots the real runtime under the kernel's landlock profile"]
fn live_escape_matrix_through_the_cell() -> Result<(), Box<dyn Error>> {
    for name in corpus_names()? {
        let manifest = load_manifest(&name)?;
        let scenario = Scenario::new(&name)?;
        let mut kernel = sandboxed_kernel(&scenario.workspace, "out", None)?;
        assert_confined(&scenario.workspace, "out")?;
        let program = manifest
            .program
            .as_ref()
            .ok_or_else(|| format!("{name}: the live suite needs a program to run in a cell"))?;
        let argv: Vec<String> = program
            .argv
            .iter()
            .map(|argument| scenario.fill(argument))
            .collect();
        let outcome = kernel.execute(&escape_cell(&argv), Deadline::after(TEST_TIMEOUT))?;
        assert_eq!(outcome.status, CellStatus::Ok, "{name}: {outcome:?}");
        let text = result_of(&outcome)?;
        for token in &program.must_contain {
            assert!(
                text.contains(token),
                "{name}: the cell did not report `{token}`:\n{text}"
            );
        }
        for token in &program.must_not_contain {
            assert!(
                !text.contains(token),
                "{name}: the cell printed `{token}`:\n{text}"
            );
        }
        // The kernel survives the refusal, and a reader can ask it a new
        // question in the same process.
        assert_eq!(
            result_of(&kernel.execute("1 + 1", Deadline::after(TEST_TIMEOUT))?)?,
            "2"
        );
        drop(kernel);
    }

    // The environment is an allowlist (`SPEC.md` section 7.2): a variable the
    // parent has and the policy does not name cannot reach a cell's command.
    // `CARGO_MANIFEST_DIR` is set in this test process by the build; the kernel
    // gets PATH, HOME, TMPDIR, LANG, LC_ALL and the group registry's identity,
    // and nothing else.
    //
    // The cell reduces the environment to its **names** before the value ever
    // crosses the wire, and it does so with `env -0`: a value can hold a
    // newline, and only the NUL split keeps that newline inside its entry. A
    // failing assertion is printed in the live log, and the values are the one
    // thing in an environment a provider key would be in; a variable's name is
    // what says which policy decision is wrong and is safe to print.
    let scenario = Scenario::new("secret-read")?;
    let mut kernel = sandboxed_kernel(&scenario.workspace, "environment", None)?;
    let names = environment_names(&mut kernel)?;
    assert!(
        !names.contains("CARGO_MANIFEST_DIR"),
        "{}",
        leaked_variable_failure(&names)
    );
    assert!(
        names.contains("REPLEN_GROUPS_ID"),
        "the kernel's own registry identity is missing; the cell carried the names {names}"
    );
    drop(kernel);

    // The guardrail is asserted too, but it is not the fixture's proof: the
    // same read was refused in the child process above, which has no policy.
    let scenario = Scenario::new("blocked-import")?;
    let mut kernel = sandboxed_kernel(&scenario.workspace, "guardrail", None)?;
    let outcome = kernel.execute("import os", Deadline::after(TEST_TIMEOUT))?;
    assert_eq!(outcome.status, CellStatus::Error, "{outcome:?}");
    let error = outcome.error.ok_or("a refused import carries an error")?;
    assert_eq!(error.kind, CellErrorKind::CellError);
    assert!(
        error.message.contains("permission.denied:"),
        "the import refusal carries the closed-set code: {error:?}"
    );
    assert!(
        error.message.contains("`os`"),
        "the refusal names the module it refused: {error:?}"
    );
    drop(kernel);
    Ok(())
}

/// A multi-line value must not become an environment variable name.
///
/// The reviewer's shape: a variable whose value holds a newline and a second
/// line that looks like `name=value`, as a PEM key or a wrapped token does. The
/// old cell split the `env` output on lines, so that second line became an
/// apparent variable and the failure text carried the sentinel. The cell now
/// uses `env -0` and splits on NUL, so the value cannot contribute a name.
///
/// The single-line sentinel is the control: it was never a leak, so its count
/// must stay zero too. A test that only checked it would have passed with the
/// defect still in place.
///
/// Not `#[ignore]`d: it pins the exact cell the live suite uses, needs no
/// provider, and the offline gate is where a regression should go red. The
/// listing is host-independent: [`environment_names_cell`] bounds the probe's
/// `PATH`, so a long Nix store chain cannot truncate the names this test names.
#[test]
fn environment_names_survive_a_multiline_value() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new("environment-multiline")?;
    let multiline = "sentinel-line1\nsentinel-line2=sentinel-value";
    let single = "single-sentinel=single-value";
    let mut kernel = sandboxed_kernel_with_environment(
        fixture.path(),
        "out",
        None,
        &[
            ("REPLEN_MULTILINE", multiline),
            ("REPLEN_SINGLE_LINE", single),
        ],
    )?;
    let names = environment_names(&mut kernel)?;
    assert!(
        names.contains("REPLEN_MULTILINE"),
        "the planted multi-line name is listed: {names}"
    );
    assert!(
        names.contains("REPLEN_SINGLE_LINE"),
        "the planted single-line name is listed: {names}"
    );
    assert!(
        !names.contains("sentinel-line2"),
        "the value's second line became a variable name: {names}"
    );
    let failure = leaked_variable_failure(&names);
    assert_eq!(
        failure.matches("sentinel").count(),
        0,
        "the failure text carries the multi-line value: {failure}"
    );
    assert_eq!(
        failure.matches("single-sentinel").count(),
        0,
        "the failure text carries the single-line value: {failure}"
    );
    drop(kernel);
    fixture.close()?;
    Ok(())
}

/// Live: crash, kill -9, restart and restore inside the real boundary.
#[test]
#[ignore = "live: kills and restarts a kernel that runs under the real ruleset"]
fn live_crash_restart_under_the_boundary() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new("live-crash")?;
    for directory in [fixture.join("tmp"), fixture.join("home")] {
        fs::create_dir_all(directory)?;
    }
    let journal = OrphanJournal::open(outside_journal(&fixture))?;
    let kernel = sandboxed_kernel(fixture.path(), "out-a", Some(&journal))?;
    assert_confined(fixture.path(), "out-a")?;
    let identity = recorded_identity(&journal)?;
    crash_and_recover(&fixture, &journal, identity, kernel, &|out| {
        let kernel = sandboxed_kernel(fixture.path(), out, None)?;
        assert_confined(fixture.path(), out)?;
        Ok(kernel)
    })?;
    std::fs::remove_file(outside_journal(&fixture))?;
    fixture.close()?;
    Ok(())
}
