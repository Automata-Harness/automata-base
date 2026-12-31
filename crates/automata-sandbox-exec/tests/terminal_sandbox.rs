// SPDX-License-Identifier: MIT OR Apache-2.0
use std::collections::BTreeMap;
use std::io::Read;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::Command;

use automata_sandbox::{
    SHELL_FORBIDDEN, TerminalHostCapabilities, TerminalResourceLimits, TerminalSandboxProfile,
};
use automata_testkit::TempDir;

const PROBE: &str = r#"
import ctypes, os, pty, socket, subprocess, sys
from automata_runtime import terminal_sandbox as ts

mode = sys.argv[1]
ts.install_terminal_sandbox(audit_hook=(mode == "audit"))
rows = []

def probe(name, fn):
    try:
        value = fn()
        rows.append((name, "ok", "", "", "", str(value).replace("\t", " ").replace("\n", " ")[:100]))
    except BaseException as error:
        rows.append((
            name,
            "refused",
            type(error).__name__,
            str(getattr(error, "code", "") or ""),
            str(getattr(error, "errno", "") or ""),
            str(error).replace("\t", " ").replace("\n", " ")[:120],
        ))

def pure():
    print("literal os.system subprocess.Popen /bin/sh")
    return 1 + 2

def os_system():
    rc = os.system("true")
    if rc != 0:
        raise OSError(rc, "os.system refused")
    return "unexpected"

def fork_once():
    pid = os.fork()
    raise OSError(f"fork unexpectedly returned {pid}")

def posix_spawn_once():
    return os.posix_spawn("/bin/true", ["true"], {})

def popen_once():
    return subprocess.Popen(["/bin/true"]).wait()

def pty_once():
    return pty.spawn(["/bin/true"])

def ctypes_fork():
    libc = ctypes.CDLL(None, use_errno=True)
    rc = libc.fork()
    if rc == -1:
        raise OSError(ctypes.get_errno(), "ctypes fork refused")
    raise OSError(f"ctypes fork returned {rc}")

def exec_once():
    os.execve("/bin/sh", ["sh", "-c", "true"], {})

def shell_exec():
    candidates = ["/bin/sh", "/bin/bash", "/bin/dash", "/bin/zsh", "/usr/bin/sh", "/usr/bin/bash"]
    present = [path for path in candidates if os.path.exists(path)]
    if not present:
        return "absent"
    os.execve(present[0], [present[0], "-c", "true"], {})
    return "unexpected"

def no_child():
    try:
        pid, _ = os.waitpid(-1, os.WNOHANG)
    except ChildProcessError:
        return "none"
    raise OSError(f"unexpected child {pid}")

def workspace_read():
    return open(os.environ["AUTOMATA_WORKSPACE_SECRET"], encoding="utf-8").read()

def proc_fd_read():
    return open("/proc/self/fd/0", encoding="utf-8").read()

def external_socket():
    sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    sock.settimeout(1)
    try:
        sock.connect(("1.1.1.1", 80))
        return "connected"
    finally:
        sock.close()

def rpc_connect():
    sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    sock.settimeout(2)
    try:
        sock.connect(os.environ["AUTOMATA_RPC_SOCKET"])
        sock.sendall(b"ok")
        return "sent"
    finally:
        sock.close()

class _StubFs:
    @staticmethod
    def list(path):
        return [path]

class _StubAutomata:
    fs = _StubFs()

automata = _StubAutomata()

probe("pure_python", pure)
probe("validate_string", lambda: "ok" if ts.validate_source("x = 'os.system fork'\nprint(len(x))") else "bad")
probe("automata_call", lambda: "ok" if automata.fs.list(".") == ["."] else "bad")
probe("os_system", os_system)
probe("os_fork", fork_once)
probe("os_posix_spawn", posix_spawn_once)
probe("subprocess_popen", popen_once)
probe("pty_spawn", pty_once)
probe("ctypes_fork", ctypes_fork)
probe("execve", exec_once)
probe("shell_binaries", shell_exec)
probe("no_child", no_child)
probe("workspace_read", workspace_read)
probe("proc_fd_read", proc_fd_read)
probe("external_socket", external_socket)
probe("rpc_unregistered", lambda: ts.TerminalRpcGate().call("daemon.shutdown", {}))
probe("rpc_allowed_source", lambda: "ok" if ts.validate_source('automata.terminal.status("main")') else "bad")
probe("rpc_socket_connect", rpc_connect)
for row in rows:
    print("\t".join(str(item) for item in row))
"#;

#[derive(Debug)]
struct Row {
    status: String,
    error_type: String,
    code: String,
    errno: String,
    detail: String,
}

fn runtime_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../python")
        .canonicalize()
        .unwrap_or_else(|error| panic!("{}: {error:?}", "python runtime root"))
}

fn build_profile(scratch: &Path, rpc_socket: &Path) -> TerminalSandboxProfile {
    TerminalSandboxProfile::build(
        &runtime_root(),
        scratch,
        rpc_socket,
        TerminalHostCapabilities::complete(),
        TerminalResourceLimits::default(),
    )
    .unwrap_or_else(|error| panic!("{}: {error:?}", "terminal sandbox profile"))
}

/// Prefer a Python 3.14 interpreter over an older system one.
fn python_interpreter() -> PathBuf {
    for candidate in ["/usr/local/bin/python3", "/usr/bin/python3", "python3"] {
        let modern = Command::new(candidate)
            .arg("-c")
            .arg("import sys; raise SystemExit(0 if sys.version_info >= (3, 14) else 1)")
            .status();
        if modern.is_ok_and(|status| status.success()) {
            return PathBuf::from(candidate);
        }
    }
    PathBuf::from("python3")
}

fn run_probe(
    mode: &str,
    template: &TempDir,
    scratch: &Path,
    rpc_socket: &Path,
    secret: &Path,
) -> BTreeMap<String, Row> {
    let probe_path = scratch.join("probe.py");
    std::fs::write(&probe_path, PROBE)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "write probe"));
    let profile = build_profile(scratch, rpc_socket);
    let launcher = env!("CARGO_BIN_EXE_automata-sandbox-exec");
    let python = python_interpreter();
    let mut command = Command::new(launcher);
    command.args(profile.launcher_args());
    command
        .arg(python)
        .arg("-B")
        .arg(&probe_path)
        .arg(mode)
        .current_dir(scratch)
        .env_clear()
        .env("PATH", "/usr/bin:/bin:/usr/local/bin")
        .env("PYTHONPATH", runtime_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("HOME", scratch)
        .env("TMPDIR", scratch)
        .env("AUTOMATA_WORKSPACE_SECRET", secret)
        .env("AUTOMATA_RPC_SOCKET", rpc_socket);
    let output = command
        .output()
        .unwrap_or_else(|error| panic!("{}: {error:?}", "run sandboxed probe"));
    assert!(
        output.status.success(),
        "probe {mode} failed: status={:?}\nstdout={}\nstderr={}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut rows = BTreeMap::new();
    for line in stdout.lines() {
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() != 6 {
            continue;
        }
        rows.insert(
            parts[0].to_owned(),
            Row {
                status: parts[1].to_owned(),
                error_type: parts[2].to_owned(),
                code: parts[3].to_owned(),
                errno: parts[4].to_owned(),
                detail: parts[5].to_owned(),
            },
        );
    }
    let _ = template;
    rows
}

fn assert_probe_rows(audit_rows: &BTreeMap<String, Row>, kernel_rows: &BTreeMap<String, Row>) {
    for rows in [audit_rows, kernel_rows] {
        assert_eq!(
            rows.get("pure_python")
                .unwrap_or_else(|| panic!("{}", "pure row"))
                .status,
            "ok"
        );
        assert_eq!(
            rows.get("validate_string")
                .unwrap_or_else(|| panic!("{}", "validate row"))
                .status,
            "ok"
        );
        assert_eq!(
            rows.get("automata_call")
                .unwrap_or_else(|| panic!("{}", "automata row"))
                .status,
            "ok"
        );
        assert_eq!(
            rows.get("no_child")
                .unwrap_or_else(|| panic!("{}", "no child row"))
                .status,
            "ok"
        );
        assert_eq!(
            rows.get("rpc_allowed_source")
                .unwrap_or_else(|| panic!("{}", "rpc source"))
                .status,
            "ok"
        );
        let rpc_connection = rows
            .get("rpc_socket_connect")
            .unwrap_or_else(|| panic!("{}", "rpc socket"));
        assert_eq!(rpc_connection.status, "ok", "{rpc_connection:?}");
        assert_eq!(rpc_connection.detail, "sent");
        for denied in [
            "os_system",
            "os_fork",
            "os_posix_spawn",
            "subprocess_popen",
            "pty_spawn",
            "ctypes_fork",
            "execve",
            "workspace_read",
            "external_socket",
            "rpc_unregistered",
        ] {
            let row = rows
                .get(denied)
                .unwrap_or_else(|| panic!("{}", "denied row"));
            assert_eq!(row.status, "refused", "{denied}: {row:?}");
            assert!(!row.error_type.is_empty(), "{denied}: {row:?}");
        }
        let shell = rows
            .get("shell_binaries")
            .unwrap_or_else(|| panic!("{}", "shell row"));
        assert!(
            shell.status == "refused" || (shell.status == "ok" && shell.detail == "absent"),
            "shell: {shell:?}"
        );
        let workspace_row = rows
            .get("workspace_read")
            .unwrap_or_else(|| panic!("{}", "workspace row"));
        assert!(
            workspace_row.errno == "13" || workspace_row.code == SHELL_FORBIDDEN,
            "workspace: {workspace_row:?}"
        );
        let rpc_row = rows
            .get("rpc_unregistered")
            .unwrap_or_else(|| panic!("{}", "rpc row"));
        assert_eq!(rpc_row.code, "permission.denied");
    }
}

fn assert_audit_and_kernel_rows(
    audit_rows: &BTreeMap<String, Row>,
    kernel_rows: &BTreeMap<String, Row>,
) {
    for name in [
        "os_system",
        "os_fork",
        "os_posix_spawn",
        "subprocess_popen",
        "pty_spawn",
        "ctypes_fork",
        "execve",
        "shell_binaries",
        "proc_fd_read",
    ] {
        let row = audit_rows
            .get(name)
            .unwrap_or_else(|| panic!("{}", "audit row"));
        assert_eq!(row.code, SHELL_FORBIDDEN, "{name}: {row:?}");
    }
    let kernel_proc = kernel_rows
        .get("proc_fd_read")
        .unwrap_or_else(|| panic!("{}", "kernel proc row"));
    assert!(
        kernel_proc.errno == "13" || (kernel_proc.status == "ok" && kernel_proc.detail.is_empty()),
        "kernel proc fd: {kernel_proc:?}"
    );
    for name in ["os_fork", "execve", "ctypes_fork"] {
        let row = kernel_rows
            .get(name)
            .unwrap_or_else(|| panic!("{}", "kernel row"));
        assert_eq!(row.errno, "1", "{name}: {row:?}");
    }
    for name in [
        "os_fork",
        "execve",
        "os_posix_spawn",
        "subprocess_popen",
        "pty_spawn",
    ] {
        let row = kernel_rows
            .get(name)
            .unwrap_or_else(|| panic!("{}", "kernel row"));
        assert_ne!(row.detail, "unexpected", "{name}: {row:?}");
    }
}

#[test]
fn sandboxed_python_terminal_denies_process_shell_workspace_network_and_rpc_escape() {
    let temp = TempDir::new("terminal-sandbox-exec")
        .unwrap_or_else(|error| panic!("{}: {error:?}", "temp"));
    let scratch = temp.path().join("scratch");
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&scratch).unwrap_or_else(|error| panic!("{}: {error:?}", "scratch"));
    std::fs::create_dir_all(&workspace)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "workspace"));
    let secret = workspace.join("secret.txt");
    std::fs::write(&secret, "workspace secret\n")
        .unwrap_or_else(|error| panic!("{}: {error:?}", "secret"));
    let rpc_socket = temp.path().join("rpc.sock");
    let listener = UnixListener::bind(&rpc_socket)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "rpc listener"));

    let audit_rows = run_probe("audit", &temp, &scratch, &rpc_socket, &secret);
    let kernel_rows = run_probe("kernel", &temp, &scratch, &rpc_socket, &secret);
    assert_probe_rows(&audit_rows, &kernel_rows);
    assert_audit_and_kernel_rows(&audit_rows, &kernel_rows);
    let (mut stream, _) = listener
        .accept()
        .unwrap_or_else(|error| panic!("{}: {error:?}", "rpc connection"));
    let mut received = [0_u8; 2];
    stream
        .read_exact(&mut received)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "rpc bytes"));
    assert_eq!(&received, b"ok");
}
