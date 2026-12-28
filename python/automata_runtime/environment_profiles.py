# SPDX-License-Identifier: MIT OR Apache-2.0
# ruff: noqa: C901, D101, D107, EM101, PERF403, PLR0912, PLR0915, PLR2004, SIM105, TRY301
"""Classic Nix environment profiles for terminal_create and program start (T-29)."""

from __future__ import annotations

import contextlib
import hashlib
import json
import os
import pathlib
import re
import shlex
import shutil
import signal
import subprocess
import sys
import tempfile
import tomllib
from dataclasses import dataclass, field

PROFILE_KEYS = frozenset(
    {
        "description",
        "shell",
        "packages",
        "env",
        "parameters",
        "setup_timeout_ms",
    }
)
FORBIDDEN_KEYS = frozenset(
    {
        "setup",
        "bash",
        "command",
        "commands",
        "script",
        "flake",
        "flake_ref",
        "nix_flake",
        "shell_command",
    }
)
PACKAGE_RE = re.compile(r"^[A-Za-z0-9._+-]+$")
ENV_KEY_RE = re.compile(r"^[A-Za-z_][A-Za-z0-9_]*$")
SECRET_KEY_RE = re.compile(
    r"(?i)(token|secret|password|passwd|api[_-]?key|credential|auth)"
)
STORE_PATH_RE = re.compile(r"/nix/store/[A-Za-z0-9._+-]+")


class EnvironmentProfileError(RuntimeError):
    """Typed environment profile refusal."""

    def __init__(self, code: str, message: str) -> None:
        self.code = code
        self.message = message
        super().__init__(f"{code}: {message}")


@dataclass(slots=True)
class EnvironmentProfile:
    name: str
    description: str
    shell: str | None
    packages: tuple[str, ...]
    env: dict[str, object]
    parameters: tuple[str, ...]
    timeout_ms: int
    hash: str
    shell_path: str | None = None


@dataclass(slots=True)
class EnvironmentSnapshot:
    generation: int
    id: str
    hash: str
    profiles: dict[str, EnvironmentProfile]
    diagnostics: list[dict[str, object]] = field(default_factory=list)


@dataclass(slots=True)
class SetupResult:
    env: dict[str, str]
    interpreter: str
    store_mounts: tuple[str, ...]
    output: str
    secret_values: tuple[str, ...]


def _sha256_json(value: object) -> str:
    encoded = json.dumps(value, sort_keys=True, separators=(",", ":")).encode()
    return hashlib.sha256(encoded).hexdigest()


def _parse_env_value(key: str, raw: object) -> tuple[object, str | None]:
    if not isinstance(key, str) or not ENV_KEY_RE.fullmatch(key):
        raise EnvironmentProfileError(
            "environment.invalid_profile", f"env key {key!r} is not an identifier"
        )
    if isinstance(raw, str):
        if "\x00" in raw or "\n" in raw or "\r" in raw:
            raise EnvironmentProfileError(
                "environment.invalid_profile",
                f"env[{key!r}] must be a single-line NUL-free string",
            )
        return raw, None
    if isinstance(raw, dict) and set(raw) == {"secret_ref"}:
        ref = raw.get("secret_ref")
        if not isinstance(ref, str) or not ENV_KEY_RE.fullmatch(ref):
            raise EnvironmentProfileError(
                "environment.invalid_profile",
                f"env[{key!r}].secret_ref must name an environment variable",
            )
        return {"secret_ref": ref}, ref
    raise EnvironmentProfileError(
        "environment.invalid_profile",
        f'env[{key!r}] must be a string or {{ secret_ref = "NAME" }}',
    )


def parse_profiles(
    workspace_root: pathlib.Path,
    text: str,
    trusted: set[str] | None,
) -> tuple[dict[str, EnvironmentProfile], list[dict[str, object]]]:
    """Parse and validate classic environment profiles all-or-nothing."""
    diagnostics: list[dict[str, object]] = []
    try:
        parsed = tomllib.loads(text)
    except tomllib.TOMLDecodeError as error:
        return {}, [
            {
                "component": "environments",
                "file": ".automata/environments.toml",
                "profile": "",
                "message": f"invalid TOML: {error}",
            }
        ]
    unknown_top = set(parsed) - {"profiles"}
    if unknown_top:
        return {}, [
            {
                "component": "environments",
                "file": ".automata/environments.toml",
                "profile": "",
                "message": f"unknown top-level keys: {sorted(unknown_top)}",
            }
        ]
    raw_profiles = parsed.get("profiles", {})
    if not isinstance(raw_profiles, dict):
        return {}, [
            {
                "component": "environments",
                "file": ".automata/environments.toml",
                "profile": "",
                "message": "profiles must be a table",
            }
        ]
    profiles: dict[str, EnvironmentProfile] = {}
    for name, raw in raw_profiles.items():
        if (
            not isinstance(name, str)
            or not name
            or not re.fullmatch(r"[a-z0-9][a-z0-9_-]*", name)
        ):
            diagnostics.append(
                {
                    "component": "environments",
                    "file": ".automata/environments.toml",
                    "profile": str(name),
                    "message": f"invalid profile name {name!r}",
                }
            )
            continue
        if not isinstance(raw, dict):
            diagnostics.append(
                {
                    "component": "environments",
                    "file": ".automata/environments.toml",
                    "profile": name,
                    "message": "profile must be a table",
                }
            )
            continue
        keys = set(raw)
        forbidden = keys & FORBIDDEN_KEYS
        if forbidden:
            diagnostics.append(
                {
                    "component": "environments",
                    "file": ".automata/environments.toml",
                    "profile": name,
                    "message": f"free-form setup/bash fields are refused: {sorted(forbidden)}",
                }
            )
            continue
        unknown = keys - PROFILE_KEYS
        if unknown:
            diagnostics.append(
                {
                    "component": "environments",
                    "file": ".automata/environments.toml",
                    "profile": name,
                    "message": f"unknown profile keys: {sorted(unknown)}",
                }
            )
            continue
        try:
            description = str(raw.get("description", ""))
            shell = raw.get("shell")
            shell_path: str | None = None
            shell_hash: str | None = None
            if shell is not None:
                if not isinstance(shell, str) or not shell or "\x00" in shell:
                    raise EnvironmentProfileError(
                        "environment.invalid_profile",
                        "shell must be a workspace-relative path",
                    )
                pure = pathlib.PurePosixPath(shell)
                if pure.is_absolute() or ".." in pure.parts:
                    raise EnvironmentProfileError(
                        "environment.invalid_profile",
                        "shell must stay inside the workspace",
                    )
                resolved = (workspace_root / pure).resolve(strict=False)
                if (
                    resolved != workspace_root
                    and workspace_root not in resolved.parents
                ):
                    raise EnvironmentProfileError(
                        "environment.invalid_profile",
                        "shell escapes the workspace",
                    )
                if not resolved.is_file():
                    raise EnvironmentProfileError(
                        "environment.invalid_profile",
                        f"shell file {shell!r} does not exist",
                    )
                if trusted is not None and name not in trusted:
                    raise EnvironmentProfileError(
                        "environment.untrusted",
                        f"profile {name!r} uses workspace script {shell!r} without a trust pin",
                    )
                shell_path = str(resolved)
                shell_hash = hashlib.sha256(resolved.read_bytes()).hexdigest()
            raw_packages = raw.get("packages", [])
            if not isinstance(raw_packages, list):
                raise EnvironmentProfileError(
                    "environment.invalid_profile", "packages must be a list"
                )
            packages: list[str] = []
            for package in raw_packages:
                if not isinstance(package, str) or not PACKAGE_RE.fullmatch(package):
                    raise EnvironmentProfileError(
                        "environment.invalid_profile",
                        f"invalid classic nix package {package!r}",
                    )
                packages.append(package)
            if shell is None and not packages:
                raise EnvironmentProfileError(
                    "environment.invalid_profile",
                    "profile needs a classic shell file or at least one package",
                )
            raw_env = raw.get("env", {})
            if not isinstance(raw_env, dict):
                raise EnvironmentProfileError(
                    "environment.invalid_profile", "env must be a table"
                )
            env: dict[str, object] = {}
            for env_key, env_raw in raw_env.items():
                value, _ref = _parse_env_value(str(env_key), env_raw)
                env[str(env_key)] = value
            raw_parameters = raw.get("parameters", [])
            if not isinstance(raw_parameters, list):
                raise EnvironmentProfileError(
                    "environment.invalid_profile", "parameters must be a list"
                )
            parameters: list[str] = []
            for parameter in raw_parameters:
                if not isinstance(parameter, str) or not ENV_KEY_RE.fullmatch(
                    parameter
                ):
                    raise EnvironmentProfileError(
                        "environment.invalid_profile",
                        f"invalid extension parameter {parameter!r}",
                    )
                parameters.append(parameter)
            timeout_ms = raw.get("setup_timeout_ms", 15_000)
            if (
                isinstance(timeout_ms, bool)
                or not isinstance(timeout_ms, int)
                or timeout_ms < 100
                or timeout_ms > 300_000
            ):
                raise EnvironmentProfileError(
                    "environment.invalid_profile",
                    "setup_timeout_ms must be 100..300000",
                )
            identity = {
                "name": name,
                "shell": shell,
                "shell_hash": shell_hash,
                "packages": packages,
                "env": env,
                "parameters": parameters,
            }
            profile_hash = _sha256_json(identity)
            profiles[name] = EnvironmentProfile(
                name=name,
                description=description,
                shell=shell,
                shell_path=shell_path,
                packages=tuple(packages),
                env=env,
                parameters=tuple(parameters),
                timeout_ms=timeout_ms,
                hash=profile_hash,
            )
        except EnvironmentProfileError as error:
            diagnostics.append(
                {
                    "component": "environments",
                    "file": ".automata/environments.toml",
                    "profile": name,
                    "message": error.message,
                }
            )
    if diagnostics:
        return {}, diagnostics
    return profiles, []


def snapshot_for(
    generation: int,
    profiles: dict[str, EnvironmentProfile],
) -> EnvironmentSnapshot:
    """Build one immutable environment profile snapshot."""
    payload = {
        "generation": generation,
        "profiles": {
            name: {
                "hash": profile.hash,
                "shell": profile.shell,
                "packages": list(profile.packages),
                "env": profile.env,
                "parameters": list(profile.parameters),
            }
            for name, profile in sorted(profiles.items())
        },
    }
    digest = _sha256_json(payload)
    return EnvironmentSnapshot(
        generation=generation,
        id=f"envgen-{digest[:12]}",
        hash=digest,
        profiles=profiles,
    )


def resolve_parameters(
    profile: EnvironmentProfile, parameters: dict[str, object] | None
) -> tuple[dict[str, str], dict[str, str]]:
    """Validate typed extension parameters and resolve secret env values."""
    resolved: dict[str, str] = {}
    secret_values: dict[str, str] = {}
    if parameters is None:
        parameters = {}
    if not isinstance(parameters, dict):
        raise EnvironmentProfileError(
            "environment.invalid_argument", "parameters must be an object"
        )
    for key, value in parameters.items():
        if key not in profile.parameters:
            raise EnvironmentProfileError(
                "environment.invalid_argument",
                f"parameter {key!r} is not allowed by profile {profile.name!r}",
            )
        if not isinstance(value, str) or "\x00" in value or len(value) > 4096:
            raise EnvironmentProfileError(
                "environment.invalid_argument",
                f"parameter {key!r} must be a NUL-free string <= 4096 characters",
            )
        resolved[key] = value
        if SECRET_KEY_RE.search(key):
            secret_values[key] = value
    env: dict[str, str] = {}
    for key, raw in profile.env.items():
        if isinstance(raw, str):
            env[key] = raw
        elif isinstance(raw, dict) and isinstance(raw.get("secret_ref"), str):
            ref = str(raw["secret_ref"])
            secret = os.environ.get(ref)
            if secret is None:
                raise EnvironmentProfileError(
                    "environment.secret_missing",
                    f"environment profile {profile.name!r} references missing secret {ref!r}",
                )
            env[key] = secret
            secret_values[key] = secret
        else:
            raise EnvironmentProfileError(
                "environment.invalid_profile",
                f"env[{key!r}] has an unsupported value",
            )
    env.update(resolved)
    return env, secret_values


def _capture_script() -> str:
    return (
        "import json, os, sys\n"
        "payload = {\n"
        "    'env': dict(os.environ),\n"
        "    'executable': sys.executable,\n"
        "}\n"
        "print('AUTOMATA_ENV_JSON:' + json.dumps(payload, sort_keys=True))\n"
    )


def run_classic_setup(
    profile: EnvironmentProfile,
    profile_env: dict[str, str],
    *,
    workspace_root: pathlib.Path,
    setup_parent: pathlib.Path,
) -> SetupResult:
    """Run classic nix-shell in a disposable setup sandbox and capture env."""
    nix_shell = shutil.which("nix-shell")
    if nix_shell is None:
        raise EnvironmentProfileError(
            "environment.unavailable", "classic nix-shell is not available on PATH"
        )
    setup_parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    setup_dir = pathlib.Path(tempfile.mkdtemp(prefix="setup-", dir=setup_parent))
    capture = setup_dir / "capture.py"
    capture.write_text(_capture_script(), encoding="utf-8")
    command = [sys.executable, str(capture)]
    capture_command = " ".join(shlex.quote(part) for part in command)
    if profile.shell_path is not None:
        argv = [nix_shell, profile.shell_path, "--run", capture_command]
    else:
        argv = [
            nix_shell,
            "-p",
            *profile.packages,
            "--run",
            capture_command,
        ]
    setup_env: dict[str, str] = {
        "PATH": os.environ.get("PATH", "/usr/local/bin:/usr/bin:/bin"),
        "HOME": str(setup_dir),
        "TMPDIR": str(setup_dir),
        "LANG": "C",
        "LC_ALL": "C",
    }
    setup_env.update(profile_env)
    process = subprocess.Popen(  # noqa: S603
        argv,
        cwd=str(setup_dir),
        env=setup_env,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        start_new_session=True,
        text=True,
    )
    try:
        try:
            stdout, stderr = process.communicate(timeout=profile.timeout_ms / 1000.0)
        except subprocess.TimeoutExpired as error:
            try:
                os.killpg(process.pid, signal.SIGKILL)
            except OSError:
                pass
            process.communicate()
            raise EnvironmentProfileError(
                "environment.timeout",
                f"environment setup for {profile.name!r} timed out after {profile.timeout_ms} ms",
            ) from error
        output = (stdout or "") + (stderr or "")
        if process.returncode != 0:
            raise EnvironmentProfileError(
                "environment.setup_failed",
                f"nix-shell for {profile.name!r} exited {process.returncode}: {output[-1000:]}",
            )
        payload_line = next(
            (
                line[len("AUTOMATA_ENV_JSON:") :]
                for line in (stdout or "").splitlines()
                if line.startswith("AUTOMATA_ENV_JSON:")
            ),
            None,
        )
        if payload_line is None:
            raise EnvironmentProfileError(
                "environment.setup_failed",
                f"nix-shell for {profile.name!r} produced no environment capture: {output[-1000:]}",
            )
        try:
            payload = json.loads(payload_line)
        except json.JSONDecodeError as error:
            raise EnvironmentProfileError(
                "environment.setup_failed",
                f"environment capture is not JSON: {error}",
            ) from error
        raw_env = payload.get("env") if isinstance(payload, dict) else None
        if not isinstance(raw_env, dict):
            raise EnvironmentProfileError(
                "environment.setup_failed", "environment capture has no env map"
            )
        captured: dict[str, str] = {}
        for key, value in raw_env.items():
            if (
                isinstance(key, str)
                and ENV_KEY_RE.fullmatch(key)
                and isinstance(value, str)
                and "\x00" not in value
            ):
                captured[key] = value
        captured.update(profile_env)
        captured["HOME"] = str(workspace_root)
        captured["TMPDIR"] = str(workspace_root)
        interpreter = payload.get("executable") if isinstance(payload, dict) else None
        if not isinstance(interpreter, str) or not interpreter:
            interpreter = captured.get("PYTHON", sys.executable)
        mounts: set[str] = set()
        for value in [captured.get("PATH", ""), *captured.values()]:
            for match in STORE_PATH_RE.findall(value):
                mounts.add(match)
        secret_values = tuple(
            value
            for key, value in captured.items()
            if SECRET_KEY_RE.search(key) and len(value) >= 4
        )
        return SetupResult(
            env=captured,
            interpreter=interpreter,
            store_mounts=tuple(sorted(mounts)),
            output=output[-4000:],
            secret_values=secret_values,
        )
    finally:
        with contextlib.suppress(OSError):
            shutil.rmtree(setup_dir, ignore_errors=True)
