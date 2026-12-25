# SPDX-License-Identifier: MIT OR Apache-2.0
"""No-shell Python terminal sandbox: AST policy, audit hook, seccomp and RPC gate.

Python terminals cannot create processes or invoke shells. The kernel boundary is
Landlock plus the network namespace applied by `automata-sandbox-exec`, and the
seccomp filter installed here denies fork/vfork/clone/clone3/execve/execveat.
The AST check and CPython audit hook give clear typed
`automata.policy.shell_forbidden` errors before a call runs. Sandbox tooling is
loaded by the trusted terminal bootstrap before user code; cells cannot import
process or network modules.
"""

from __future__ import annotations

import ast
import ctypes
import platform
import sys
from typing import Any, NoReturn, override

from automata_runtime.automata_api_spec import TOOLS_BY_CANONICAL

SHELL_FORBIDDEN = "automata.policy.shell_forbidden"
TERMINAL_UNAVAILABLE = "terminal.unavailable"
PERMISSION_DENIED = "permission.denied"

FORBIDDEN_PROCESS_MODULES = frozenset(
    {
        "os",
        "subprocess",
        "pty",
        "ctypes",
        "multiprocessing",
        "posix",
        "nt",
        "popen2",
        "commands",
        "signal",
        "resource",
    }
)
FORBIDDEN_NETWORK_MODULES = frozenset(
    {
        "socket",
        "http",
        "urllib",
        "asyncio",
        "ftplib",
        "smtplib",
        "ssl",
        "selectors",
        "xmlrpc",
    }
)
FORBIDDEN_PROCESS_ATTRS = frozenset(
    {
        "system",
        "fork",
        "forkpty",
        "posix_spawn",
        "posix_spawnp",
        "spawn",
        "spawnl",
        "spawnle",
        "spawnlp",
        "spawnlpe",
        "spawnv",
        "spawnve",
        "spawnvp",
        "spawnvpe",
        "execv",
        "execve",
        "execvp",
        "execvpe",
        "execl",
        "execle",
        "execlp",
        "popen",
        "Popen",
        "CDLL",
        "PyDLL",
    }
)
FORBIDDEN_DYNAMIC_NAMES = frozenset({"__import__", "eval", "exec", "compile"})
SHELL_AUDIT_EVENTS = frozenset(
    {
        "os.system",
        "os.fork",
        "os.forkpty",
        "os.posix_spawn",
        "os.spawn",
        "subprocess.Popen",
        "ctypes.dlopen",
        "ctypes.dlsym",
        "ctypes.call_function",
    }
)
ALLOWED_RPC_METHODS = frozenset(TOOLS_BY_CANONICAL)


class TerminalSandboxError(RuntimeError):
    """Typed sandbox refusal with stable code, message and recovery hint."""

    def __init__(self, code: str, message: str, hint: str = "") -> None:
        """Store the refusal code, message and optional recovery hint."""
        self.code = code
        self.message = message
        self.hint = hint
        suffix = f"; {hint}" if hint else ""
        super().__init__(f"{code}: {message}{suffix}")

    @override
    def __str__(self) -> str:
        return super().__str__()


PROCESS_TOOL_HINT = (
    "use automata.terminal.start with explicit non-shell argv for a program, "
    "pure Python, or automata.fs/automata.git/automata.knowledge for files, "
    "repositories and the index"
)
FILE_TOOL_HINT = "use automata.fs tools for files, automata.git for repository work or automata.knowledge for the index"


def _forbid(hint: str = PROCESS_TOOL_HINT) -> NoReturn:
    raise TerminalSandboxError(
        SHELL_FORBIDDEN,
        "shell and process creation are forbidden in a Python terminal",
        hint,
    )


def _forbid_network() -> NoReturn:
    raise TerminalSandboxError(
        PERMISSION_DENIED,
        "network access is forbidden in a Python terminal",
        "use a typed automata.* tool",
    )


def _module_root(name: str) -> str:
    return name.split(".", 1)[0]


def _validate_import(node: ast.AST) -> None:
    if isinstance(node, ast.Import):
        for alias in node.names:
            root = _module_root(alias.name)
            if root in FORBIDDEN_PROCESS_MODULES:
                hint = (
                    FILE_TOOL_HINT
                    if root in {"pathlib", "shutil", "tempfile", "glob"}
                    else PROCESS_TOOL_HINT
                )
                _forbid(f"importing {alias.name!r} is forbidden; {hint}")
            if root in FORBIDDEN_NETWORK_MODULES:
                _forbid_network()
    elif isinstance(node, ast.ImportFrom):
        if node.level:
            _forbid("relative imports are forbidden in a Python terminal")
        root = _module_root(node.module or "")
        if root in FORBIDDEN_PROCESS_MODULES:
            hint = (
                FILE_TOOL_HINT
                if root in {"pathlib", "shutil", "tempfile", "glob"}
                else PROCESS_TOOL_HINT
            )
            _forbid(f"importing {node.module!r} is forbidden; {hint}")
        if root in FORBIDDEN_NETWORK_MODULES:
            _forbid_network()


def _validate_node(node: ast.AST) -> None:
    _validate_import(node)
    if isinstance(node, ast.Name) and node.id in FORBIDDEN_DYNAMIC_NAMES:
        _forbid(f"{node.id} is forbidden in a Python terminal; {PROCESS_TOOL_HINT}")
    if isinstance(node, ast.Attribute) and node.attr in FORBIDDEN_PROCESS_ATTRS:
        _forbid(
            f"attribute {node.attr!r} is a process or native-library API; "
            f"{PROCESS_TOOL_HINT}"
        )
    if isinstance(node, ast.Call):
        func = node.func
        if isinstance(func, ast.Name) and func.id in FORBIDDEN_DYNAMIC_NAMES:
            _forbid(f"{func.id} is forbidden in a Python terminal; {PROCESS_TOOL_HINT}")


def validate_source(source: str) -> ast.Module:
    """Parse and validate terminal cell source before execution.

    Raises:
        TerminalSandboxError: with `automata.policy.shell_forbidden` for process,
            shell, ctypes or dynamic-code constructs; `permission.denied` for
            network modules. String literals and docstrings are not matched.

    """
    tree = ast.parse(source)
    for node in ast.walk(tree):
        _validate_node(node)
    return tree


def install_audit_hook() -> None:
    """Install the CPython audit hook that refuses process/shell events."""

    def hook(event: str, _args: tuple[Any, ...]) -> None:
        if event in SHELL_AUDIT_EVENTS or event.startswith("os.exec"):
            _forbid(f"audit event {event} is forbidden; {PROCESS_TOOL_HINT}")
        if event.startswith("ctypes."):
            _forbid(
                f"native library event {event} is forbidden; use pure Python or an automata.* tool"
            )

    sys.addaudithook(hook)


def _seccomp_numbers() -> tuple[int, int, tuple[int, ...]]:
    machine = platform.machine().lower()
    if machine in {"x86_64", "amd64"}:
        return 317, 38, (56, 57, 58, 435, 59, 322)
    if machine in {"aarch64", "arm64"}:
        return 277, 38, (220, 435, 221, 281)
    raise TerminalSandboxError(
        TERMINAL_UNAVAILABLE,
        f"unsupported architecture {machine!r} for terminal seccomp",
    )


def install_process_lock() -> None:
    """Install the kernel-enforced seccomp deny-list for process creation.

    Raises:
        TerminalSandboxError: `terminal.unavailable` when seccomp/prctl fails or
            the architecture is unsupported. There is no fallback.

    """
    if not sys.platform.startswith("linux"):
        raise TerminalSandboxError(
            TERMINAL_UNAVAILABLE, "seccomp process lock requires Linux"
        )
    sys_seccomp, pr_set_no_new_privs, denied = _seccomp_numbers()

    class SockFilter(ctypes.Structure):
        _fields_ = [
            ("code", ctypes.c_ushort),
            ("jt", ctypes.c_ubyte),
            ("jf", ctypes.c_ubyte),
            ("k", ctypes.c_uint32),
        ]

    class SockFprog(ctypes.Structure):
        _fields_ = [("len", ctypes.c_ushort), ("filter", ctypes.POINTER(SockFilter))]

    libc = ctypes.CDLL(None, use_errno=True)
    prctl = libc.prctl
    prctl.argtypes = [
        ctypes.c_int,
        ctypes.c_ulong,
        ctypes.c_ulong,
        ctypes.c_ulong,
        ctypes.c_ulong,
    ]
    prctl.restype = ctypes.c_int
    if prctl(pr_set_no_new_privs, 1, 0, 0, 0) != 0:
        errno = ctypes.get_errno()
        raise TerminalSandboxError(
            TERMINAL_UNAVAILABLE,
            f"prctl(PR_SET_NO_NEW_PRIVS) failed with errno {errno}",
        )

    bpf_ld_w_abs = 0x20
    bpf_jmp_jeq_k = 0x15
    bpf_ret_k = 0x06
    ret_allow = 0x7FFF0000
    ret_eperm = 0x00050000 | 1
    instructions: list[tuple[int, int, int, int]] = [(bpf_ld_w_abs, 0, 0, 0)]
    for number in denied:
        instructions.append((bpf_jmp_jeq_k, 0, 1, number))
        instructions.append((bpf_ret_k, 0, 0, ret_eperm))
    instructions.append((bpf_ret_k, 0, 0, ret_allow))
    filters = (SockFilter * len(instructions))(
        *(SockFilter(*item) for item in instructions)
    )
    program = SockFprog(len(instructions), filters)
    syscall = libc.syscall
    syscall.restype = ctypes.c_long
    result = syscall(
        ctypes.c_long(sys_seccomp),
        ctypes.c_uint(1),
        ctypes.c_uint(0),
        ctypes.byref(program),
    )
    if result != 0:
        errno = ctypes.get_errno()
        raise TerminalSandboxError(
            TERMINAL_UNAVAILABLE,
            f"seccomp(SECCOMP_SET_MODE_FILTER) failed with errno {errno}",
        )


def install_terminal_sandbox(*, audit_hook: bool = True) -> None:
    """Install the process seccomp lock and optional audit hook, fail-closed."""
    install_process_lock()
    if audit_hook:
        install_audit_hook()


class TerminalRpcGate:
    """Closed-method gate for the scoped terminal daemon socket."""

    def __init__(self, allowed: frozenset[str] = ALLOWED_RPC_METHODS) -> None:
        """Use a closed allowlist of registered RPC method names."""
        self._allowed = allowed

    def authorize(self, method: str) -> None:
        """Refuse an unregistered RPC method with a typed refusal."""
        if method not in self._allowed:
            raise TerminalSandboxError(
                PERMISSION_DENIED,
                f"unregistered terminal RPC method {method!r}",
                "call a registered automata.<module>.<tool> method",
            )

    def call(self, method: str, arguments: dict[str, object] | None = None) -> object:
        """Authorize a method, then report the transport is not yet wired."""
        self.authorize(method)
        raise TerminalSandboxError(
            TERMINAL_UNAVAILABLE,
            f"terminal RPC method {method!r} needs the scoped daemon socket",
            f"arguments={arguments!r}",
        )
