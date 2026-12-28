# SPDX-License-Identifier: MIT OR Apache-2.0
"""Direct-argv program-terminal policy: shell refusal and allowlisted inputs.

The harness never builds a command string and never invokes a shell. Program
terminals accept explicit argv, a workspace-relative virtual cwd, an allowlisted
environment map and optional initial stdin. Shell interpreters, shell applets,
multicall busybox names, symlinks to shells and shell-shebang scripts are
refused with `automata.policy.shell_forbidden` before any process starts.
"""

from __future__ import annotations

import contextlib
import functools
import hashlib
import os
import pathlib
import shlex
import shutil
from dataclasses import dataclass

SHELL_FORBIDDEN = "automata.policy.shell_forbidden"
INVALID_ARGUMENT = "terminal.invalid_argument"
UNAVAILABLE = "terminal.unavailable"

SHELL_NAMES = frozenset(
    {
        "sh",
        "bash",
        "dash",
        "zsh",
        "fish",
        "rbash",
        "ksh",
        "mksh",
        "ash",
        "hush",
        "yash",
        "posh",
        "csh",
        "tcsh",
        "pwsh",
        "powershell",
        "cmd",
        "cmd.exe",
        "nix-shell",
        "nix",
        "nix-build",
        "nix-instantiate",
        "nix-env",
    }
)
ALLOWED_ENV_KEYS = frozenset(
    {
        "PATH",
        "HOME",
        "TMPDIR",
        "LANG",
        "LC_ALL",
        "LC_CTYPE",
        "TERM",
        "NO_COLOR",
        "CI",
        "RUST_BACKTRACE",
        "RUSTUP_HOME",
        "CARGO_HOME",
        "PYTHONUNBUFFERED",
        "PYTHONDONTWRITEBYTECODE",
        "PYTHONPATH",
        "VIRTUAL_ENV",
    }
)
MAX_ARGV = 256
MAX_ARG_CHARS = 8192
MAX_ENV_VALUE_CHARS = 4096
MAX_STDIN_CHARS = 65_536
MAX_ENV_SPLIT_DEPTH = 8
ENV_SPLIT_FLAG_CHARS = 2


class ProgramPolicyError(RuntimeError):
    """Typed program-terminal policy refusal."""

    def __init__(self, code: str, message: str, hint: str = "") -> None:
        """Store code, message and optional recovery hint."""
        self.code = code
        self.message = message
        self.hint = hint
        suffix = f"; {hint}" if hint else ""
        super().__init__(f"{code}: {message}{suffix}")


@dataclass(frozen=True, slots=True)
class ProgramRequest:
    """Validated direct-argv program terminal launch request."""

    argv: tuple[str, ...]
    requested_argv: tuple[str, ...]
    executable: pathlib.Path
    launch_path: pathlib.Path
    cwd: pathlib.Path
    cwd_relative: str
    env: dict[str, str]
    stdin: str | None


def _basename(raw: str) -> str:
    return pathlib.PurePosixPath(raw.rstrip("/")).name.lower()


def _is_shell_name(name: str) -> bool:
    lowered = name.lower()
    return (
        lowered in SHELL_NAMES
        or lowered == "busybox"
        or lowered.startswith(("busybox.", "busybox-"))
    )


def _shell_refusal(what: str) -> ProgramPolicyError:
    return ProgramPolicyError(
        SHELL_FORBIDDEN,
        f"shell interpreter or applet {what!r} is forbidden in a program terminal",
        "use automata.terminal.start with explicit argv for a non-shell program; the harness never constructs a shell command",
    )


def _file_digest(path: pathlib.Path) -> str | None:
    try:
        digest = hashlib.sha256()
        with path.open("rb") as handle:
            while True:
                chunk = handle.read(1024 * 1024)
                if not chunk:
                    break
                digest.update(chunk)
        return digest.hexdigest()
    except OSError:
        return None


@functools.cache
def _known_shell_digests() -> dict[str, str]:
    candidates: set[pathlib.Path] = set()
    for name in (*sorted(SHELL_NAMES), "busybox"):
        found = shutil.which(name)
        if found is not None:
            with contextlib.suppress(OSError):
                candidates.add(pathlib.Path(found).resolve())
    for raw in (
        "/bin/sh",
        "/bin/bash",
        "/bin/dash",
        "/bin/zsh",
        "/usr/bin/sh",
        "/usr/bin/bash",
        "/usr/bin/dash",
        "/usr/bin/zsh",
    ):
        candidate = pathlib.Path(raw)
        if candidate.exists():
            with contextlib.suppress(OSError):
                candidates.add(candidate.resolve())
    digests: dict[str, str] = {}
    for candidate in candidates:
        value = _file_digest(candidate)
        if value is not None:
            digests[value] = str(candidate)
    return digests


def _is_known_shell_binary(executable: pathlib.Path) -> bool:
    if _is_shell_name(_basename(str(executable))):
        return True
    digest = _file_digest(executable)
    if digest is None:
        return False
    return digest in _known_shell_digests()


def _check_env_split_payload(payload: str, *, depth: int = 0) -> None:
    if depth > MAX_ENV_SPLIT_DEPTH:
        raise ProgramPolicyError(INVALID_ARGUMENT, "env split-string nesting too deep")
    try:
        tokens = shlex.split(payload)
    except ValueError as error:
        raise ProgramPolicyError(
            INVALID_ARGUMENT, f"env split-string is malformed: {error}"
        ) from error
    if not tokens:
        return
    target = _env_target(tokens, 0, depth=depth + 1)
    if target is not None and _is_shell_name(_basename(target)):
        raise _shell_refusal(target)


def _env_target(argv: list[str], start: int, *, depth: int = 0) -> str | None:
    index = start
    while index < len(argv):
        entry = argv[index]
        if entry == "--":
            index += 1
            break
        if entry in {"-S", "--split-string"}:
            if index + 1 >= len(argv):
                raise ProgramPolicyError(
                    INVALID_ARGUMENT, "env -S requires a split-string argument"
                )
            _check_env_split_payload(argv[index + 1], depth=depth)
            index += 2
            continue
        if entry.startswith("--split-string="):
            _check_env_split_payload(entry.split("=", 1)[1], depth=depth)
            index += 1
            continue
        if entry.startswith("-S") and len(entry) > ENV_SPLIT_FLAG_CHARS:
            _check_env_split_payload(entry[2:], depth=depth)
            index += 1
            continue
        if entry in {"-u", "--unset", "-C", "--chdir", "--argv0"}:
            index += 2
            continue
        if entry.startswith("-") or "=" in entry:
            index += 1
            continue
        break
    if index < len(argv):
        return argv[index]
    return None


def _check_env_wrapper(argv: list[str], names: tuple[str, ...]) -> None:
    if "env" not in names:
        return
    target = _env_target(argv, 1)
    if target is not None and _is_shell_name(_basename(target)):
        raise _shell_refusal(target)


def _check_shebang(executable: pathlib.Path) -> None:
    try:
        with executable.open("rb") as handle:
            header = handle.read(512)
    except OSError:
        return
    if not header.startswith(b"#!"):
        return
    line = header.split(b"\n", 1)[0][2:].decode("utf-8", errors="replace").strip()
    try:
        parts = shlex.split(line)
    except ValueError:
        parts = line.split()
    if not parts:
        return
    interpreter = parts[0]
    name = _basename(interpreter)
    if _is_shell_name(name):
        raise _shell_refusal(interpreter)
    if name != "env":
        return
    target = _env_target(parts, 1)
    if target is not None and _is_shell_name(_basename(target)):
        raise _shell_refusal(target)


def _validate_argv(argv: object) -> list[str]:
    if isinstance(argv, (str, bytes)) or not isinstance(argv, (list, tuple)):
        raise ProgramPolicyError(
            INVALID_ARGUMENT, "argv must be a non-empty list of strings"
        )
    if not argv or len(argv) > MAX_ARGV:
        raise ProgramPolicyError(
            INVALID_ARGUMENT, f"argv must contain 1..{MAX_ARGV} entries"
        )
    result: list[str] = []
    for index, raw in enumerate(argv):
        if not isinstance(raw, str) or not raw:
            raise ProgramPolicyError(
                INVALID_ARGUMENT, f"argv[{index}] must be a non-empty string"
            )
        if "\x00" in raw or len(raw) > MAX_ARG_CHARS:
            raise ProgramPolicyError(
                INVALID_ARGUMENT,
                f"argv[{index}] must be NUL-free and <= {MAX_ARG_CHARS} characters",
            )
        result.append(raw)
    return result


def _build_env(
    requested: object,
    workspace_root: pathlib.Path,
    base_env: dict[str, str] | None = None,
) -> dict[str, str]:
    if requested is None:
        requested = {}
    if not isinstance(requested, dict):
        raise ProgramPolicyError(INVALID_ARGUMENT, "env must be an object")
    env: dict[str, str] = {
        "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
        "HOME": str(workspace_root),
        "TMPDIR": str(workspace_root),
        "LANG": "C",
        "LC_ALL": "C",
    }
    if base_env is not None:
        env.update(
            {
                key: value
                for key, value in base_env.items()
                if key
                and "\x00" not in key
                and "\x00" not in value
                and len(value) <= MAX_ENV_VALUE_CHARS
            }
        )
    for key, value in requested.items():
        if not isinstance(key, str) or key not in ALLOWED_ENV_KEYS:
            raise ProgramPolicyError(
                INVALID_ARGUMENT,
                f"env key {key!r} is not allowlisted; allowed: {', '.join(sorted(ALLOWED_ENV_KEYS))}",
            )
        if (
            not isinstance(value, str)
            or len(value) > MAX_ENV_VALUE_CHARS
            or "\x00" in value
        ):
            raise ProgramPolicyError(
                INVALID_ARGUMENT,
                f"env[{key!r}] must be a NUL-free string <= {MAX_ENV_VALUE_CHARS} characters",
            )
        env[key] = value
    path_value = env.get("PATH")
    if path_value is None or path_value == "":
        raise ProgramPolicyError(INVALID_ARGUMENT, "PATH must not be empty")
    return env


def _resolve_cwd(workspace_root: pathlib.Path, raw: object) -> tuple[pathlib.Path, str]:
    if not isinstance(raw, str) or not raw:
        raise ProgramPolicyError(INVALID_ARGUMENT, "cwd must be a non-empty string")
    if "\x00" in raw or pathlib.PurePosixPath(raw).is_absolute():
        raise ProgramPolicyError(
            INVALID_ARGUMENT, "cwd must be a workspace-relative path"
        )
    candidate = (workspace_root / raw).resolve(strict=False)
    if candidate != workspace_root and workspace_root not in candidate.parents:
        raise ProgramPolicyError(INVALID_ARGUMENT, f"cwd {raw!r} escapes the workspace")
    if not candidate.is_dir():
        raise ProgramPolicyError(INVALID_ARGUMENT, f"cwd {raw!r} is not a directory")
    relative = (
        "."
        if candidate == workspace_root
        else candidate.relative_to(workspace_root).as_posix()
    )
    return candidate, relative


def _resolve_executable(
    raw: str, cwd: pathlib.Path, env: dict[str, str]
) -> tuple[pathlib.Path, pathlib.Path]:
    if "/" in raw:
        candidate = pathlib.Path(raw)
        if not candidate.is_absolute():
            candidate = cwd / candidate
        try:
            launch = candidate
            launch.stat()
            resolved = launch.resolve(strict=True)
        except OSError as error:
            raise ProgramPolicyError(
                UNAVAILABLE, f"executable {raw!r} cannot be resolved: {error}"
            ) from error
    else:
        found = shutil.which(raw, path=env.get("PATH", ""))
        if found is None:
            raise ProgramPolicyError(
                UNAVAILABLE, f"executable {raw!r} was not found on PATH"
            )
        launch = pathlib.Path(found)
        resolved = launch.resolve(strict=True)
    if not resolved.is_file():
        raise ProgramPolicyError(UNAVAILABLE, f"executable {raw!r} is not a file")
    return launch, resolved


def validate_program_request(  # noqa: PLR0913
    argv: object,
    *,
    workspace_root: pathlib.Path,
    cwd: object = ".",
    env: object = None,
    stdin: object = None,
    base_env: dict[str, str] | None = None,
) -> ProgramRequest:
    """Validate one direct-argv request and refuse every shell form."""
    raw_argv = _validate_argv(argv)
    invoked_name = _basename(raw_argv[0])
    if _is_shell_name(invoked_name):
        raise _shell_refusal(raw_argv[0])
    if stdin is not None:
        if not isinstance(stdin, str) or len(stdin) > MAX_STDIN_CHARS:
            raise ProgramPolicyError(
                INVALID_ARGUMENT,
                f"stdin must be a string <= {MAX_STDIN_CHARS} characters",
            )
        if "\x00" in stdin:
            raise ProgramPolicyError(INVALID_ARGUMENT, "stdin must not contain NUL")
    built_env = _build_env(env, workspace_root, base_env)
    resolved_cwd, cwd_relative = _resolve_cwd(workspace_root, cwd)
    launch_path, executable = _resolve_executable(raw_argv[0], resolved_cwd, built_env)
    if _is_shell_name(_basename(str(executable))) or _is_known_shell_binary(executable):
        raise _shell_refusal(str(executable))
    _check_env_wrapper(raw_argv, (invoked_name, _basename(str(executable))))
    _check_shebang(executable)
    return ProgramRequest(
        argv=(str(launch_path), *raw_argv[1:]),
        requested_argv=tuple(raw_argv),
        executable=executable,
        launch_path=launch_path,
        cwd=resolved_cwd,
        cwd_relative=cwd_relative,
        env=built_env,
        stdin=stdin if isinstance(stdin, str) else None,
    )
