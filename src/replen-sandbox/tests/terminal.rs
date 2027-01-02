// SPDX-License-Identifier: MIT OR Apache-2.0
use std::os::unix::net::UnixListener;
use std::path::PathBuf;

use replen_base::replen_sandbox::{
    DENIED_PROCESS_SYSCALLS, Need, NetworkMode, SHELL_BINARIES, TERMINAL_UNAVAILABLE,
    TerminalHostCapabilities, TerminalProcessControls, TerminalResourceLimits,
    TerminalSandboxError, TerminalSandboxProfile,
};
use replen_base::replen_testkit::TempDir;

struct Fixture {
    temp: TempDir,
    runtime: PathBuf,
    scratch: PathBuf,
    rpc_socket: PathBuf,
    workspace_file: PathBuf,
}

fn fixture() -> Fixture {
    let temp = TempDir::new("terminal-sandbox-profile")
        .unwrap_or_else(|error| panic!("{}: {error:?}", "temp"));
    let runtime = temp.path().join("runtime");
    let scratch = temp.path().join("scratch");
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(runtime.join("replen_runtime"))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "runtime dir"));
    std::fs::create_dir_all(&scratch)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "scratch dir"));
    std::fs::create_dir_all(&workspace)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "workspace dir"));
    std::fs::write(
        runtime.join("replen_runtime").join("marker.py"),
        "MARKER = True\n",
    )
    .unwrap_or_else(|error| panic!("{}: {error:?}", "runtime file"));
    let workspace_file = workspace.join("secret.txt");
    std::fs::write(&workspace_file, "workspace secret\n")
        .unwrap_or_else(|error| panic!("{}: {error:?}", "workspace file"));
    let rpc_socket = temp.path().join("rpc.sock");
    let _listener = UnixListener::bind(&rpc_socket)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "rpc listener"));
    Fixture {
        temp,
        runtime,
        scratch,
        rpc_socket,
        workspace_file,
    }
}

fn build(
    fixture: &Fixture,
    capabilities: TerminalHostCapabilities,
) -> Result<TerminalSandboxProfile, TerminalSandboxError> {
    TerminalSandboxProfile::build(
        &fixture.runtime,
        &fixture.scratch,
        &fixture.rpc_socket,
        capabilities,
        TerminalResourceLimits::default(),
    )
}

#[test]
fn missing_sandbox_primitive_refuses_terminal_creation_without_fallback() {
    let fixture = fixture();
    let cases = [
        (
            "landlock",
            TerminalHostCapabilities {
                landlock: false,
                ..TerminalHostCapabilities::complete()
            },
        ),
        (
            "seccomp",
            TerminalHostCapabilities {
                process: TerminalProcessControls {
                    seccomp: false,
                    ..TerminalProcessControls::COMPLETE
                },
                ..TerminalHostCapabilities::complete()
            },
        ),
        (
            "cgroup",
            TerminalHostCapabilities {
                process: TerminalProcessControls {
                    cgroup: false,
                    ..TerminalProcessControls::COMPLETE
                },
                ..TerminalHostCapabilities::complete()
            },
        ),
        (
            "network_namespace",
            TerminalHostCapabilities {
                network_namespace: false,
                ..TerminalHostCapabilities::complete()
            },
        ),
    ];
    for (missing_name, capabilities) in cases {
        assert_eq!(capabilities.missing(), vec![missing_name]);
        let error = build(&fixture, capabilities)
            .err()
            .unwrap_or_else(|| panic!("{}", "missing primitive must refuse"));
        assert_eq!(error.code(), TERMINAL_UNAVAILABLE, "{error}");
        assert_eq!(
            error.to_string().split(':').next(),
            Some(TERMINAL_UNAVAILABLE),
            "{error}"
        );
        assert!(error.to_string().contains(missing_name), "{error}");
        let TerminalSandboxError::Unavailable { missing, .. } = error else {
            panic!("expected unavailable refusal");
        };
        assert_eq!(missing, vec![missing_name]);
    }
    let none = TerminalHostCapabilities {
        landlock: false,
        process: TerminalProcessControls {
            seccomp: false,
            cgroup: false,
        },
        network_namespace: false,
    };
    assert_eq!(
        none.missing(),
        vec!["landlock", "seccomp", "cgroup", "network_namespace"]
    );
    assert!(build(&fixture, none).is_err());
}

#[test]
fn terminal_profile_grants_only_runtime_scratch_rpc_and_system_paths() {
    let fixture = fixture();
    let profile = build(&fixture, TerminalHostCapabilities::complete())
        .unwrap_or_else(|error| panic!("{}: {error:?}", "profile"));
    let inner = profile.profile();
    assert_eq!(inner.name(), "terminal");
    assert_eq!(
        inner.cwd(),
        fixture
            .scratch
            .canonicalize()
            .unwrap_or_else(|error| panic!("{}: {error:?}", "cwd"))
    );
    assert_eq!(inner.network_mode(), &NetworkMode::Off);
    assert!(inner.network_mode().needs_namespace());
    assert!(
        inner
            .decide(
                &fixture.runtime.join("replen_runtime/marker.py"),
                Need::Read
            )
            .is_allowed()
    );
    assert!(
        !inner
            .decide(
                &fixture.runtime.join("replen_runtime/marker.py"),
                Need::Execute
            )
            .is_allowed()
    );
    assert!(
        inner
            .decide(&fixture.scratch.join("output.txt"), Need::Write)
            .is_allowed()
    );
    assert!(inner.decide(&fixture.rpc_socket, Need::Write).is_allowed());
    assert!(
        !inner
            .decide(&fixture.rpc_socket, Need::Execute)
            .is_allowed()
    );
    assert!(
        !inner
            .decide(&fixture.workspace_file, Need::Read)
            .is_allowed()
    );
    assert!(
        !inner
            .decide(
                fixture
                    .workspace_file
                    .parent()
                    .unwrap_or_else(|| panic!("{}", "workspace")),
                Need::List
            )
            .is_allowed()
    );
    assert!(
        !inner
            .decide(
                &fixture
                    .rpc_socket
                    .parent()
                    .unwrap_or_else(|| panic!("{}", "temp"))
                    .join("outside.txt"),
                Need::Write
            )
            .is_allowed()
    );

    assert_eq!(profile.denied_syscalls(), DENIED_PROCESS_SYSCALLS);
    for syscall in ["fork", "vfork", "clone", "clone3", "execve", "execveat"] {
        assert!(profile.denied_syscalls().contains(&syscall), "{syscall}");
    }
    assert_eq!(profile.shell_binaries(), SHELL_BINARIES);
    for shell in ["sh", "bash", "dash", "zsh", "busybox"] {
        assert!(profile.shell_binaries().contains(&shell), "{shell}");
    }
    let limits = profile.limits();
    assert_eq!(limits, TerminalResourceLimits::default());
    assert!(limits.memory_bytes > 0 && limits.cpu_quota_micros > 0 && limits.pids_max > 0);
    let args = profile.launcher_args();
    assert_eq!(
        args.last().map(|arg| arg.to_string_lossy().to_string()),
        Some(String::from("--"))
    );
    let description = profile.describe();
    assert!(
        description
            .contains("seccomp denies: fork, vfork, clone, clone3, execve, execveat, pidfd_getfd")
    );
    assert!(
        description.contains("shell binaries refused: sh, bash, dash, zsh, busybox, pwsh, cmd.exe")
    );
    assert!(description.contains("network: off"));
}

#[test]
fn child_profile_skips_the_nested_network_namespace_and_grants_extra_roots() {
    let fixture = fixture();
    let skill = fixture.temp.path().join("skill");
    let audit = fixture.temp.path().join("audit");
    std::fs::create_dir_all(&skill).unwrap_or_else(|error| panic!("{}: {error:?}", "skill dir"));
    std::fs::create_dir_all(&audit).unwrap_or_else(|error| panic!("{}: {error:?}", "audit dir"));
    let profile = TerminalSandboxProfile::build_child_with_roots(
        &fixture.runtime,
        &[skill.as_path()],
        &[audit.as_path()],
        &fixture.scratch,
        &fixture.rpc_socket,
        TerminalHostCapabilities::complete(),
        TerminalResourceLimits::default(),
    )
    .unwrap_or_else(|error| panic!("{}: {error:?}", "child profile"));
    let args: Vec<String> = profile
        .launcher_args()
        .into_iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let net = args
        .windows(2)
        .find(|pair| pair[0] == "--net")
        .map(|pair| pair[1].clone());
    assert_eq!(net.as_deref(), Some("on"));
    assert!(
        profile
            .profile()
            .grants()
            .iter()
            .any(|grant| grant.path() == skill.as_path()
                && grant.access() == replen_base::replen_sandbox::Access::Read),
        "skill root not granted: {:?}",
        profile.profile().grants()
    );
    assert!(
        profile
            .profile()
            .grants()
            .iter()
            .any(|grant| grant.path() == audit.as_path()
                && grant.access() == replen_base::replen_sandbox::Access::ReadWrite),
        "audit root not granted: {:?}",
        profile.profile().grants()
    );
}

#[test]
fn invalid_resource_limits_and_missing_paths_are_refused() {
    let fixture = fixture();
    let invalid = TerminalSandboxProfile::build(
        &fixture.runtime,
        &fixture.scratch,
        &fixture.rpc_socket,
        TerminalHostCapabilities::complete(),
        TerminalResourceLimits {
            memory_bytes: 0,
            ..TerminalResourceLimits::default()
        },
    )
    .err()
    .unwrap_or_else(|| panic!("{}", "zero memory refused"));
    assert_eq!(invalid.code(), "terminal.invalid_argument");
    assert!(invalid.to_string().contains("non-zero"));

    let missing_runtime = fixture.temp.path().join("missing-runtime");
    let error = TerminalSandboxProfile::build(
        &missing_runtime,
        &fixture.scratch,
        &fixture.rpc_socket,
        TerminalHostCapabilities::complete(),
        TerminalResourceLimits::default(),
    )
    .err()
    .unwrap_or_else(|| panic!("{}", "missing runtime refused"));
    assert!(error.to_string().contains("missing-runtime"), "{error}");
    assert!(!missing_runtime.exists());
}
