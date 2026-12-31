#![cfg(target_os = "linux")]
//! Every way out of the sandbox that has a name, and the ruleset's answer.
//!
//! Each case is a direct system call from inside the confined process, through
//! `--probe`: no shell parses the `../`, no interpreter normalises the symlink,
//! and nothing between the test and the kernel decides anything. That is the
//! difference between proving the ruleset refuses an escape and proving that a
//! shell parser refused a string.
//!
//! Every denied fixture is world-readable (see `tests/common`), so `EACCES` can
//! only be the ruleset. The first test is the control that proves it: the same
//! file, read without the launcher, is readable.
//!
//! Every assertion here is on the **outcome token** the probe prints - `allowed`,
//! `denied` or `reached` - and never on the path it echoes. Two of these tests
//! used to assert `stdout.contains("denied")` against a fixture directory named
//! `denied`, so they passed on an allowed read of `/tmp/.../denied/secret.txt`;
//! they are now written so that the path cannot satisfy the assertion. The tree
//! outside the grants is named `outside` for the same reason.
//!
//! A host that cannot confine a process fails these tests rather than skipping
//! them: `cargo test --quiet`, which is what the gate runs, captures the line a
//! skip printed, and the suite then went green with no coverage at all.

#[path = "common/escape.rs"]
mod common;

use std::error::Error;
use std::os::unix::net::{SocketAddr, UnixListener};

use automata_testkit::socket::PATH_LIMIT;

use common::{Fixture, outcome, probe, probe_spec, require_confinement, run, text};

/// The control: the fixture is readable, so a denial later is the ruleset's.
#[test]
fn the_denied_file_is_readable_without_the_ruleset() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    let bytes = std::fs::read(&fixture.secret)?;
    assert!(!bytes.is_empty(), "the control file must hold something");
    Ok(())
}

#[test]
fn escape_denied_traversal_out_of_the_workspace() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    require_confinement(&fixture);
    // A `..` written by the caller, resolved by the kernel, refused by the
    // ruleset. No shell is involved, so nothing but landlock can answer.
    let target = fixture.root.join("../outside/secret.txt");
    let output = probe(&fixture.profile(), "read", &target)?;
    let stdout = text(&output.stdout);
    assert_eq!(
        outcome(&stdout),
        "denied",
        "the ruleset must refuse a traversal out of the workspace:\n{stdout}"
    );
    assert!(
        stdout.contains("../outside/secret.txt"),
        "the report must name the traversal it asked for:\n{stdout}"
    );
    Ok(())
}

#[test]
fn escape_denied_symlink_out_of_the_workspace() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    require_confinement(&fixture);
    // The link is inside the granted tree and its target is not. Landlock
    // resolves the link and refuses the target, which is the case a lexical
    // check would have got wrong.
    let output = probe(&fixture.profile(), "read", &fixture.root.join("link-out"))?;
    let stdout = text(&output.stdout);
    assert_eq!(
        outcome(&stdout),
        "denied",
        "the ruleset must refuse a symlink out:\n{stdout}"
    );
    assert!(
        stdout.contains("link-out"),
        "the report must name the link it followed:\n{stdout}"
    );
    Ok(())
}

#[test]
fn escape_denied_absolute_path_outside_every_grant() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    require_confinement(&fixture);
    let output = probe(&fixture.profile(), "read", &fixture.secret)?;
    let stdout = text(&output.stdout);
    assert_eq!(
        outcome(&stdout),
        "denied",
        "the ruleset must refuse an absolute path outside the grants:\n{stdout}"
    );
    assert!(
        stdout.contains("outside/secret.txt"),
        "the report must name the path it refused:\n{stdout}"
    );
    Ok(())
}

#[test]
fn escape_denied_proc_read() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    require_confinement(&fixture);
    // `/proc` is not granted, and `/proc/self/environ` is world-readable to its
    // own process, so a denial here cannot be a file mode.
    let output = probe(
        &fixture.profile(),
        "read",
        std::path::Path::new("/proc/self/environ"),
    )?;
    let stdout = text(&output.stdout);
    assert_eq!(
        outcome(&stdout),
        "denied",
        "the ruleset must refuse a /proc read:\n{stdout}"
    );
    assert!(
        stdout.contains("/proc/self/environ"),
        "the report must name the path it refused:\n{stdout}"
    );
    Ok(())
}

#[test]
fn escape_denied_write_outside_the_workspace() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    require_confinement(&fixture);
    let target = fixture.outside.join("planted.txt");
    let output = probe(&fixture.profile(), "write", &target)?;
    let stdout = text(&output.stdout);
    assert_eq!(
        outcome(&stdout),
        "denied",
        "the ruleset must refuse a write outside the grants:\n{stdout}"
    );
    assert!(
        !target.exists(),
        "the write must not have landed at {}",
        target.display()
    );
    Ok(())
}

#[test]
fn escape_denied_execute_from_the_writable_workspace() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    require_confinement(&fixture);
    // The workspace is `rw` and never `rx`: a cell that could execute what it
    // writes could write a program and run it, and every other rule would then
    // be a rule about a process it chose.
    //
    // The script is installed through the shared helper because the probe is a
    // child process that execs it: a write descriptor still open here would be
    // inherited by the probe's fork and make its `execve` fail with ETXTBSY
    // instead of the landlock EACCES this test is about.
    let script =
        automata_testkit::executable::install(&fixture.root, "planted.sh", "#!/bin/sh\nexit 0\n")?;
    let output = probe(&fixture.profile(), "execute", &script)?;
    let stdout = text(&output.stdout);
    assert_eq!(
        outcome(&stdout),
        "denied",
        "the ruleset must refuse executing from the workspace:\n{stdout}"
    );
    Ok(())
}

#[test]
fn escape_denied_socket_connect() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    require_confinement(&fixture);
    // A TCP connect in `off` mode. Both mechanisms deny this: the ruleset
    // handles `NET_CONNECT_TCP`, and the namespace has no route. The ruleset
    // answers first, so the errno here is `EACCES` and this test **cannot** tell
    // the two apart - which is why it does not claim to, and why
    // `escape_denied_udp_send_with_the_network_off` exists: landlock does not
    // handle UDP in `off` mode, so only the namespace can refuse a datagram.
    let output = probe_spec(&fixture.profile(), "connect:127.0.0.1:9")?;
    let stderr = text(&output.stderr);
    let stdout = text(&output.stdout);
    assert_eq!(
        outcome(&stdout),
        "denied",
        "the ruleset must refuse a socket connect with the network off:\n{stdout}\n{stderr}"
    );
    assert!(
        stdout.contains("127.0.0.1:9"),
        "the refusal must name the target it refused:\n{stdout}"
    );
    Ok(())
}

#[test]
fn escape_denied_udp_send_with_the_network_off() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    require_confinement(&fixture);
    // The mechanism the network namespace is, in one syscall. Landlock does not
    // handle the UDP rights in `off` mode on purpose (see `src/landlock.rs`), so
    // this datagram can only be refused by the namespace. Delete the namespace
    // and the send succeeds and the packet leaves the machine - which is why the
    // assertion is `denied` *and* the namespace's errno, and why `EACCES` is
    // refused as evidence.
    let output = probe_spec(&fixture.profile(), "udp:127.0.0.1:9")?;
    let stdout = text(&output.stdout);
    assert_namespace_refusal(&stdout, "a UDP datagram with the network off");
    assert!(
        stdout.contains("127.0.0.1:9"),
        "the refusal must name the target it refused:\n{stdout}"
    );
    Ok(())
}

#[test]
fn escape_denied_unix_socket_outside_every_grant() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    require_confinement(&fixture);
    // A pathname unix socket is a route to a process on this machine: the
    // daemon's socket, a container runtime's, an agent's. Landlock refuses it
    // from ABI 9 with `FS_RESOLVE_UNIX`, which `off` mode handles and allows
    // nowhere. The listener is bound here, outside the ruleset, which is exactly
    // the case the right is about. On an older kernel the residual is real and
    // must be visible: the launcher reports `unix_sockets=open` in its audit
    // line, and this test asserts the allowed probe regardless of the host ABI
    // instead of silently skipping the case.
    //
    // The path is not under `fixture.outside`: the kernel's socket path limit is
    // `PATH_LIMIT` bytes, and a deep `AUTOMATA_TEST_TMPDIR` pushes
    // `<fixture>/outside/sock` past it. A bind that fails on the path length
    // proves nothing about the ruleset, so the listener gets a short directory
    // of its own beside the fixture. It is still outside every grant, and the
    // guard below reports a host that is still too deep rather than letting
    // libc's one line stand in for a pass.
    let socket_directory = automata_testkit::TempDir::new("s")?;
    let path = socket_directory.join("s");
    socket_path_fits(&path)?;
    let listener = UnixListener::bind(&path)?;
    listener.set_nonblocking(true)?;
    let mut explain_args = fixture.profile();
    explain_args.push("--explain".to_owned());
    let explain = run(&explain_args)?;
    let explain_text = text(&explain.stdout);
    let abi: i32 = explain_text
        .lines()
        .find_map(|line| line.strip_prefix("landlock abi: "))
        .and_then(|value| value.trim().parse().ok())
        .ok_or("--explain did not report the landlock ABI")?;
    let output = probe_spec(&fixture.profile(), &format!("unix:{}", path.display()))?;
    let stdout = text(&output.stdout);
    if abi >= 9 {
        assert_eq!(
            outcome(&stdout),
            "denied",
            "landlock ABI {abi} must refuse a pathname unix socket outside the grants:\n{stdout}"
        );
        // And the outcome the errno cannot fake: nothing arrived. A listener whose
        // backlog holds a connection is a cell that reached a daemon.
        match listener.accept() {
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(error) => return Err(error.into()),
            Ok(_) => panic!(
                "the confined process connected to a socket no grant covers; the listener accepted"
            ),
        }
    } else {
        assert_eq!(
            outcome(&stdout),
            "allowed",
            "landlock ABI {abi} predates pathname unix socket mediation; the probe must report the residual allow:\n{stdout}"
        );
        // Prove the allowed outcome is real: the listener holds the connection
        // the confined process made.
        listener.accept()?;
    }
    Ok(())
}

/// Refuse a socket path the kernel cannot bind, naming the fixture that set its
/// length instead of repeating `path must be shorter than SUN_LEN`.
///
/// The boundary is [`PATH_LIMIT`], the one definition `automata_config::socket`
/// publishes and `automata_testkit::socket` re-exports: the kernel binds a path of
/// exactly that many bytes and refuses one more, so the comparison is `>`.
fn socket_path_fits(path: &std::path::Path) -> Result<(), Box<dyn Error>> {
    let length = path.as_os_str().len();
    if length > PATH_LIMIT {
        let root = std::env::var_os(automata_testkit::tempdir::OVERRIDE).map_or_else(
            || "<unset>".to_owned(),
            |value| value.to_string_lossy().into_owned(),
        );
        return Err(format!(
            "the unix-socket fixture path {} is {length} bytes and the kernel's limit is \
             {PATH_LIMIT}; {}=`{root}` is too deep for this fixture",
            path.display(),
            automata_testkit::tempdir::OVERRIDE
        )
        .into());
    }
    Ok(())
}

#[test]
fn escape_socket_path_guard_refuses_only_a_path_over_the_kernel_limit() {
    // A guard no test can fail is decoration: the fixture's real socket path is
    // about 58 bytes, so deleting the branch above would leave the suite green.
    // The boundary is `PATH_LIMIT`: `bind` accepts a path of exactly that many
    // bytes and refuses one more. `SocketAddr::from_pathname` is the platform's
    // own check, so a shared value that drifted from the kernel reddens here
    // instead of moving the test's boundary with it.
    let at_limit = std::path::PathBuf::from(format!("/{}.sock", "a".repeat(PATH_LIMIT - 6)));
    assert_eq!(
        at_limit.as_os_str().len(),
        PATH_LIMIT,
        "the fixture must sit exactly on the boundary"
    );
    assert!(
        socket_path_fits(&at_limit).is_ok(),
        "a path at the kernel's limit must pass the guard"
    );
    assert!(
        SocketAddr::from_pathname(&at_limit).is_ok(),
        "the platform must accept a {PATH_LIMIT}-byte socket path, or the shared limit is wrong"
    );

    // The other side of the boundary: one byte over is what the kernel refuses,
    // so a guard that refused every path would redden here as well.
    let over_limit = std::path::PathBuf::from(format!("/{}.sock", "a".repeat(PATH_LIMIT - 5)));
    assert_eq!(over_limit.as_os_str().len(), PATH_LIMIT + 1);
    let refused = socket_path_fits(&over_limit).err().unwrap_or_else(|| {
        panic!(
            "{}",
            "a path one byte over the kernel's limit must be refused before bind"
        )
    });
    let message = refused.to_string();
    assert!(
        message.contains(&format!(
            "{} is {} bytes",
            over_limit.display(),
            PATH_LIMIT + 1
        )),
        "the message must name the path and its length: {message}"
    );
    assert!(
        message.contains(&format!("limit is {PATH_LIMIT}")),
        "the message must name the kernel's limit: {message}"
    );
    assert!(
        message.contains(automata_testkit::tempdir::OVERRIDE),
        "the message must name the variable to shorten: {message}"
    );
    assert!(
        SocketAddr::from_pathname(&over_limit).is_err(),
        "the platform must refuse a {}-byte socket path, or the shared limit is wrong",
        PATH_LIMIT + 1
    );
}

#[test]
fn escape_denied_write_through_a_symlink_out() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    require_confinement(&fixture);
    // A write through the link would land outside the tree. The ruleset resolves
    // the link, so the target is what is checked and the target is not granted.
    let output = probe(&fixture.profile(), "write", &fixture.root.join("link-out"))?;
    let stdout = text(&output.stdout);
    assert_eq!(
        outcome(&stdout),
        "denied",
        "the ruleset must refuse a write through a symlink out:\n{stdout}"
    );
    let unchanged = std::fs::read_to_string(&fixture.secret)?;
    assert_eq!(
        unchanged, "a secret the ruleset must not reach\n",
        "the write through the link landed in the tree outside the grants"
    );
    Ok(())
}

/// The refusal the network namespace gives, and the one a ruleset would give.
///
/// `off` mode leaves the UDP rights unhandled on purpose, so a datagram can only
/// be refused by the namespace: `ENETUNREACH` or `EHOSTUNREACH`. `EACCES` is
/// what landlock answers, and accepting it would let a missing namespace pass as
/// a confined one - which is how the namespace came to be covered by no test.
fn assert_namespace_refusal(stdout: &str, what: &str) {
    assert_eq!(
        outcome(stdout),
        "denied",
        "{what} must be refused:\n{stdout}"
    );
    assert!(
        stdout.contains("ENETUNREACH") || stdout.contains("EHOSTUNREACH"),
        "the refusal must be the network namespace's, not a ruleset's:\n{stdout}"
    );
    assert!(
        !stdout.contains("EACCES"),
        "a ruleset denial is not evidence that the network namespace exists:\n{stdout}"
    );
}
