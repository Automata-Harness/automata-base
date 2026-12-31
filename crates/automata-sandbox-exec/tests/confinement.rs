#![cfg(target_os = "linux")]
//! The launcher's own contract: order, refusal, and what it reports.
//!
//! The escape tests prove the ruleset holds. These prove the three things that
//! make the ruleset the boundary rather than an intention:
//!
//! 1. **The ruleset is on before the program runs.** A program whose first
//!    statement reads a path no grant covers cannot succeed, and it cannot be
//!    that the read happened before the ruleset: the launcher is the process that
//!    execs it, and it applies first.
//! 2. **A refusal is exit 2 and the program never runs.** A profile that cannot
//!    be applied leaves the marker the program would have written absent.
//! 3. **A refusal names the path.** Landlock's own refusal does not, so the
//!    launcher has to.
//!
//! Plus the wire format: the argv `automata_sandbox::Profile::launcher_args` writes is
//! the argv this binary reads. The two are separate parsers on purpose (the
//! launcher has no runtime dependencies), so the agreement is tested rather than
//! assumed.

#[path = "common/confinement.rs"]
mod common;

use std::error::Error;
use std::path::Path;

use automata_sandbox::{Access, NetworkMode, Profile};
use common::{Fixture, outcome, probe_spec, require_confinement, run, run_program, text};

#[test]
fn the_ruleset_is_applied_before_the_program_runs() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    require_confinement(&fixture);
    // The program's first statement reads a file no grant covers. If the
    // ruleset were applied after the interpreter started, this would succeed.
    let script = format!("open({:?}).read()", fixture.secret.display().to_string());
    let output = run_program(&fixture.profile(), "python3", &["-c", &script])?;
    let stderr = text(&output.stderr);
    assert!(
        !output.status.success(),
        "the program must not be able to read a denied file:\n{stderr}"
    );
    assert!(
        stderr.contains("Permission denied") || stderr.contains("PermissionError"),
        "the program must fail on the read, not on something else:\n{stderr}"
    );
    // The audit line is written after the ruleset is applied and before control
    // leaves the launcher, so its presence in the same stream is the order.
    assert!(
        stderr.contains("confined abi="),
        "the launcher must report the ruleset before it execs:\n{stderr}"
    );
    Ok(())
}

#[test]
fn a_program_that_reads_inside_the_grants_runs() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    require_confinement(&fixture);
    // The control for the test above: the same launcher, the same profile, a
    // path a grant covers. A sandbox that refused everything would pass the
    // escape tests and fail here.
    let script = format!(
        "print(open({:?}).read().strip())",
        fixture.root.join("inside.txt").display().to_string()
    );
    let output = run_program(&fixture.profile(), "python3", &["-c", &script])?;
    let stdout = text(&output.stdout);
    assert!(
        output.status.success(),
        "the program must run inside its grants:\n{}\n{}",
        stdout,
        text(&output.stderr)
    );
    assert!(
        stdout.contains("inside the workspace"),
        "the program must read the file it was granted:\n{stdout}"
    );
    Ok(())
}

#[test]
fn a_profile_that_cannot_be_applied_never_runs_the_program() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    let marker = fixture.root.join("ran.txt");
    let mut args = fixture.profile();
    // A grant that cannot become a rule: the path is not there. The launcher
    // must refuse, and the program must not have written its marker.
    args.push("--rw".to_owned());
    args.push(fixture.path().join("absent").display().to_string());
    let script = format!("open({:?}, 'w').write('ran')", marker.display().to_string());
    let output = run_program(&args, "python3", &["-c", &script])?;
    assert_eq!(
        output.status.code(),
        Some(2),
        "a profile that cannot be applied is exit 2:\n{}",
        text(&output.stderr)
    );
    assert!(
        !marker.exists(),
        "the program ran under a profile that could not be applied"
    );
    Ok(())
}

#[test]
fn a_refusal_names_the_path_it_could_not_grant() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    let absent = fixture.path().join("absent");
    let mut args = fixture.profile();
    args.push("--ro".to_owned());
    args.push(absent.display().to_string());
    let output = run_program(&args, "python3", &["-c", "pass"])?;
    let stderr = text(&output.stderr);
    assert_eq!(output.status.code(), Some(2), "{stderr}");
    assert!(
        stderr.contains(&absent.display().to_string()),
        "the refusal must name the path it could not grant:\n{stderr}"
    );
    assert!(
        stderr.contains("sandbox."),
        "the refusal must carry one of the two sandbox codes:\n{stderr}"
    );
    Ok(())
}

#[test]
fn a_working_directory_no_grant_covers_is_refused() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    let mut args = fixture.profile();
    // The working directory is the denied tree; the grants do not change.
    if let Some(index) = args.iter().position(|arg| arg == "--cwd")
        && let Some(slot) = args.get_mut(index + 1)
    {
        *slot = fixture.outside.display().to_string();
    }
    let output = run_program(&args, "python3", &["-c", "pass"])?;
    let stderr = text(&output.stderr);
    assert_eq!(output.status.code(), Some(2), "{stderr}");
    assert!(
        stderr.contains("inside no grant"),
        "the refusal must say the working directory is uncovered:\n{stderr}"
    );
    Ok(())
}

#[test]
fn a_proxy_that_is_not_loopback_is_refused_before_anything_runs() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    let marker = fixture.root.join("ran.txt");
    let args = fixture.profile_with("proxy:10.0.0.1:3128");
    let script = format!("open({:?}, 'w').write('ran')", marker.display().to_string());
    let output = run_program(&args, "python3", &["-c", &script])?;
    let stderr = text(&output.stderr);
    assert_eq!(output.status.code(), Some(2), "{stderr}");
    assert!(
        stderr.contains("10.0.0.1"),
        "the refusal must name the endpoint:\n{stderr}"
    );
    assert!(!marker.exists(), "the program ran under a refused profile");
    Ok(())
}

#[test]
fn proxy_mode_reaches_its_port_and_refuses_every_other() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    require_confinement(&fixture);
    // The positive half of `proxy`: the granted port is reachable, and a port
    // next to it is not. Without this, dropping the port rule (`add_port_rule`)
    // leaves the whole suite green, because every other network test is about
    // `off` - the mode that does not build a port rule at all.
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let port = listener.local_addr()?.port();
    let other = if port == u16::MAX { port - 1 } else { port + 1 };
    let args = fixture.profile_with(&format!("proxy:127.0.0.1:{port}"));

    let allowed = probe_spec(&args, &format!("connect:127.0.0.1:{port}"))?;
    let stdout = text(&allowed.stdout);
    assert_eq!(
        outcome(&stdout),
        "allowed",
        "the proxy port is what `proxy` grants:\n{stdout}"
    );
    match listener.accept() {
        Ok(_) => {}
        Err(error) => panic!("the granted port never saw the connection: {error}"),
    }

    let denied = probe_spec(&args, &format!("connect:127.0.0.1:{other}"))?;
    let stdout = text(&denied.stdout);
    assert_eq!(
        outcome(&stdout),
        "denied",
        "every port but the proxy's must be refused:\n{stdout}"
    );
    assert!(
        stdout.contains("EACCES"),
        "the refusal must be the ruleset's, not a closed port's:\n{stdout}"
    );
    Ok(())
}

#[test]
fn proxy_mode_tells_the_program_the_bracketed_url() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    require_confinement(&fixture);
    // `proxy` is the one mode that has to tell the program where the proxy is,
    // and an IPv6 endpoint written bare is `http://::1:3128`, which is not a
    // URL: the address's colons and the port's are indistinguishable without
    // brackets. The program prints what it was given, so the assertion is on
    // the environment the launcher built and not on a second `format!` in this
    // test.
    let args = fixture.profile_with("proxy:[::1]:3128");
    let script = "import os; print(os.environ['HTTP_PROXY']); print(os.environ['http_proxy'])";
    let output = run_program(&args, "python3", &["-c", script])?;
    let stdout = text(&output.stdout);
    assert!(
        output.status.success(),
        "the program must run under `proxy`:\n{stdout}\n{}",
        text(&output.stderr)
    );
    let urls: Vec<&str> = stdout.lines().filter(|line| !line.is_empty()).collect();
    assert_eq!(
        urls,
        vec!["http://[::1]:3128", "http://[::1]:3128"],
        "the proxy URL must bracket the IPv6 literal:\n{stdout}"
    );
    Ok(())
}

#[test]
fn explain_lists_every_grant_in_force() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    let args = fixture.profile();
    let mut explain = args.clone();
    explain.push("--explain".to_owned());
    let output = run(&explain)?;
    let stdout = text(&output.stdout);
    require_confinement(&fixture);
    // Every path in the profile appears, with its access, and nothing is
    // applied: this is the report `doctor --sandbox` is built on. The profile's
    // paths are compared canonical, because `/lib` and `/lib64` are symlinks
    // into `/usr/lib` on this distribution and a grant is written against the
    // inode, not the name.
    for flag in ["--ro", "--rx", "--rw"] {
        let paths = args
            .iter()
            .enumerate()
            .filter(|(_, arg)| arg.as_str() == flag)
            .filter_map(|(index, _)| args.get(index + 1));
        for path in paths {
            let resolved =
                std::fs::canonicalize(path).unwrap_or_else(|_| std::path::PathBuf::from(path));
            assert!(
                stdout.contains(&resolved.display().to_string()),
                "the report must list the grant on {}:\n{stdout}",
                resolved.display()
            );
        }
    }
    assert!(
        stdout.contains("network: off"),
        "the report must name the network mode:\n{stdout}"
    );
    assert!(
        stdout.contains("nothing has been applied"),
        "the report must say it applied nothing:\n{stdout}"
    );
    Ok(())
}

#[test]
fn the_launcher_reads_the_argv_the_profile_writes() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    require_confinement(&fixture);
    // The two sides of the wire format, end to end: a profile built by
    // `automata-sandbox` is handed to the launcher unchanged, and the launcher runs
    // the program under it. The session state is where `automata-cli` really puts it
    // - `<workspace>/<marker>/sessions/<id>` - and not a sibling directory, so the
    // argv under test is the argv a session produces.
    let session = fixture.session()?;
    let profile = Profile::kernel(&fixture.root, &session)?;
    assert_eq!(profile.network_mode(), &NetworkMode::Off);
    assert!(
        profile
            .grants()
            .iter()
            .any(|grant| grant.access() == Access::ReadWrite),
        "the kernel profile must grant something read-write"
    );
    assert!(
        profile
            .grants()
            .iter()
            .any(|grant| grant.path() == session.canonicalize().unwrap_or_default()),
        "the session state must be granted: the runtime writes its artifacts there"
    );
    let args: Vec<String> = profile
        .launcher_args()
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let output = run_program(&args, "python3", &["-c", "print('wire ok')"])?;
    let stdout = text(&output.stdout);
    assert!(
        output.status.success(),
        "the launcher must accept the profile's own argv:\n{stdout}\n{}",
        text(&output.stderr)
    );
    assert!(stdout.contains("wire ok"), "{stdout}");
    Ok(())
}

#[test]
fn the_profile_round_trips_through_its_own_argv() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    let session = fixture.session()?;
    let profile = Profile::kernel(&fixture.root, &session)?;
    let args = profile.launcher_args();
    let read_back = Profile::from_launcher_args(&args)?;
    assert_eq!(read_back.grants(), profile.grants());
    assert_eq!(read_back.cwd(), profile.cwd());
    assert_eq!(read_back.network_mode(), profile.network_mode());
    Ok(())
}

#[test]
fn a_cell_can_create_a_fifo_and_a_socket_in_its_workspace() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    require_confinement(&fixture);
    // `grant.rs` says a write grant can create in its path. A FIFO and a unix
    // socket are the two ordinary objects that sentence covers beyond files and
    // directories, and the ruleset handles `FS_MAKE_FIFO` and `FS_MAKE_SOCK`;
    // without them both calls answer EACCES even though the mode allows them.
    let script = "import os, socket\n\
                  os.mkfifo('fifo')\n\
                  sock = socket.socket(socket.AF_UNIX)\n\
                  sock.bind('sock')\n\
                  print('created')";
    let output = run_program(&fixture.profile(), "python3", &["-c", script])?;
    let stdout = text(&output.stdout);
    let stderr = text(&output.stderr);
    assert!(
        output.status.success(),
        "the workspace grant must allow the two objects:\n{stdout}\n{stderr}"
    );
    assert!(stdout.contains("created"), "{stdout}");
    assert!(
        fixture.root.join("fifo").exists(),
        "the FIFO was not created"
    );
    assert!(
        fixture.root.join("sock").exists(),
        "the unix socket was not created"
    );
    Ok(())
}

#[test]
fn a_runtime_outside_the_workspace_is_read_only() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    require_confinement(&fixture);
    // The other half of the profile's read-only decision: when the runtime is
    // outside the workspace, the grant is a real rule. A test that only checked
    // the prediction would miss a launcher that never adds the rule; this write
    // either lands (the grant is a no-op or missing) or is EACCES.
    let runtime = fixture.path().join("runtime");
    std::fs::create_dir_all(runtime.join("automata_runtime"))?;
    let marker = runtime.join("automata_runtime/marker.py");
    std::fs::write(&marker, "unchanged\n")?;
    let session = fixture.session()?;
    let profile = Profile::kernel_with_roots(&fixture.root, &session, &[runtime.as_path()])?;
    let args: Vec<String> = profile
        .launcher_args()
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let script = format!(
        "open({:?}, 'w').write('changed')",
        marker.display().to_string()
    );
    let output = run_program(&args, "python3", &["-c", &script])?;
    let stderr = text(&output.stderr);
    assert!(
        !output.status.success(),
        "a read-only runtime outside the workspace must not be writable:\n{stderr}"
    );
    assert!(
        stderr.contains("Permission denied") || stderr.contains("PermissionError"),
        "the write must be refused by the ruleset:\n{stderr}"
    );
    assert_eq!(
        std::fs::read_to_string(&marker)?,
        "unchanged\n",
        "the write landed in the runtime"
    );
    Ok(())
}

#[test]
fn a_child_that_calls_setsid_is_still_confined() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    require_confinement(&fixture);
    // Landlock is inherited across fork and exec, and `setsid` changes the
    // session, not the domain. R2.6's residual leans on exactly that: a cell
    // that daemonises must not escape the ruleset. The child calls `setsid`,
    // then execs a grandchild that reads a path outside every grant; a `7` is
    // the grandchild's own `PermissionError`.
    let inner = format!(
        "import sys\ntry:\n    open({:?}).read()\nexcept PermissionError:\n    sys.exit(7)\nsys.exit(0)",
        fixture.secret.display().to_string()
    );
    let script = format!(
        "import os, subprocess\nos.setsid()\nchild = subprocess.run([\"python3\", \"-c\", {inner:?}])\nprint(child.returncode)"
    );
    let output = run_program(&fixture.profile(), "python3", &["-c", &script])?;
    let stdout = text(&output.stdout);
    let stderr = text(&output.stderr);
    assert!(
        output.status.success(),
        "the setsid child must run, its grandchild must fail:\n{stdout}\n{stderr}"
    );
    assert_eq!(
        stdout.trim(),
        "7",
        "the grandchild must be refused the secret after setsid:\n{stdout}\n{stderr}"
    );
    Ok(())
}

#[test]
fn a_program_without_the_separator_is_refused() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    let mut args = fixture.profile();
    // No `--`, so the launcher has no way to tell where its flags stop. It
    // refuses rather than guessing which argv element was the program.
    args.push("python3".to_owned());
    let output = run(&args)?;
    let stderr = text(&output.stderr);
    assert_eq!(output.status.code(), Some(2), "{stderr}");
    assert!(
        stderr.contains("`--`"),
        "the refusal must name the missing separator:\n{stderr}"
    );
    Ok(())
}

#[test]
fn the_program_runs_in_the_profile_s_working_directory() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    require_confinement(&fixture);
    let output = run_program(
        &fixture.profile(),
        "python3",
        &["-c", "import os; print(os.getcwd())"],
    )?;
    let stdout = text(&output.stdout);
    let expected = fixture
        .root
        .canonicalize()
        .unwrap_or_else(|_| fixture.root.clone());
    assert!(
        stdout.contains(&expected.display().to_string()),
        "the program must start in {}:\n{stdout}",
        expected.display()
    );
    Ok(())
}

#[test]
fn a_device_ioctl_reaches_the_driver_under_the_ruleset() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    require_confinement(&fixture);
    // `FS_IOCTL_DEV` is handled from ABI 5. Whether an opened file may be used
    // with `ioctl(2)` is decided at `open(2)`, so a ruleset that handled the
    // right and did not carry it on the grant would fail here with `EACCES`.
    // `ENOTTY` is `/dev/null` answering, which is the proof the call reached the
    // driver and the grant carries the right.
    let output = probe_spec(&fixture.profile(), "ioctl:/dev/null")?;
    let stdout = text(&output.stdout);
    assert_eq!(
        outcome(&stdout),
        "reached",
        "the device must answer a granted ioctl:\n{stdout}"
    );
    assert!(
        stdout.contains("ENOTTY"),
        "the device's own answer is what proves the ruleset let the ioctl \
         through:\n{stdout}"
    );
    Ok(())
}

#[test]
fn the_probe_reports_what_the_ruleset_allows() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    require_confinement(&fixture);
    let inside = fixture.root.join("inside.txt");
    let output = common::probe(&fixture.profile(), "read", &inside)?;
    let stdout = text(&output.stdout);
    assert!(
        stdout.contains("allowed"),
        "a granted read must be reported as allowed:\n{stdout}"
    );
    assert!(
        stdout.contains("grants: "),
        "the report must list what the ruleset allowed:\n{stdout}"
    );
    assert!(
        stdout.contains(&Path::new("/usr").display().to_string()),
        "the report must list the system grants:\n{stdout}"
    );
    Ok(())
}
