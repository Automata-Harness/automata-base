# ruff: noqa: ANN401, TRY003, TRY004, TRY301, EM101, EM102, C901, D102, D105, D107, PLR0912, PLR0913, PLR0915, PT018
"""Session-local REPL-Tools exposed as `tools.<namespace>.<tool>`.

The host validates manifests with `automata-repl-tools`; this module is the
kernel-side binding. It reads `AUTOMATA_REPL_TOOLS` when the host provides a
JSON descriptor, otherwise discovers `<workspace>/.automata/tools/*/tool.toml`
and `~/.automata/tools/*/tool.toml`; legacy `repl-tools` roots are read below
the canonical root for migration. A broken package is isolated:
it is skipped with a warning on stderr, never hiding a healthy one.

Each declared entry is imported once at install time and wrapped in a callable.
The wrapper keeps Python's own argument validation (calling the target function)
and turns a tool exception into a typed `ReplToolError` that names the binding.
"""

from __future__ import annotations

import contextlib
import importlib
import inspect
import json
import os
import select
import subprocess
import sys
import time
import tomllib
from pathlib import Path
from typing import Any, cast, override

_ENV = "AUTOMATA_REPL_TOOLS"
_RUNTIME_ROOT = str(Path(__file__).resolve().parents[1])
_WORKER_TIMEOUT = 30.0
_RESERVED = frozenset(
    {
        "ai",
        "automata",
        "bash",
        "audit",
        "ui",
        "tools",
        "show",
        "Target",
        "ContextOptions",
        "Diff",
        "Table",
        "Tree",
    }
)


class ReplToolError(RuntimeError):
    """A REPL-Tool call failed or the binding refused it."""

    def __init__(self, binding: str, message: str) -> None:
        super().__init__(f"{binding}: {message}")
        self.binding = binding
        self.message = message


def _lifecycle(event: str, **data: object) -> None:
    session = os.environ.get("AUTOMATA_SESSION_DIR")
    if session is None or session == "":
        return
    try:
        from automata_runtime.policy import audit as policy_audit  # noqa: PLC0415

        with policy_audit.expected("repl-tool-lifecycle"):
            path = Path(session) / "tools.lifecycle.jsonl"
            path.parent.mkdir(parents=True, exist_ok=True)
            with path.open("a", encoding="utf-8") as handle:
                handle.write(
                    json.dumps({"event": event, **data}, sort_keys=True) + "\n"
                )
    except OSError:
        pass


class _PackageWorker:
    """A warm worker process for one REPL-Tool package.

    The parent imports the package once and forks a child per call. The child
    installs the audit hook, runs the call in its scope and exits, preserving
    fresh per-call module state while removing interpreter startup and import
    cost from every call.
    """

    __slots__ = (
        "_cwd",
        "_cwd_override",
        "_directory",
        "_env",
        "_env_override",
        "_proc",
        "_raw_env",
    )

    def __init__(
        self,
        directory: str,
        *,
        cwd: str | None = None,
        env: dict[str, str] | None = None,
    ) -> None:
        self._directory = directory
        self._cwd_override = cwd
        self._env_override = env
        self._env: dict[str, str] | None = None
        self._raw_env: dict[str, str] | None = None
        self._cwd: str | None = None
        self._proc: subprocess.Popen[bytes] | None = None

    def _start(self, raw_env: dict[str, str], cwd: str) -> subprocess.Popen[bytes]:
        self._close()
        env = raw_env.copy()
        existing = env.get("PYTHONPATH", "")
        env["PYTHONPATH"] = _RUNTIME_ROOT + (os.pathsep + existing if existing else "")
        env["PYTHONSAFEPATH"] = "1"
        env["PYTHONDONTWRITEBYTECODE"] = "1"
        proc = subprocess.Popen(
            [
                sys.executable,
                "-P",
                "-m",
                "automata_runtime.repl_tools_worker",
                "--serve",
            ],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            bufsize=0,
            env=env,
            cwd=cwd,
        )
        self._proc = proc
        self._env = env
        self._raw_env = raw_env
        self._cwd = cwd
        return proc

    def _close(self) -> None:
        proc = self._proc
        self._proc = None
        if proc is None:
            return
        if proc.poll() is None:
            with contextlib.suppress(OSError):
                proc.kill()
        with contextlib.suppress(Exception):
            proc.wait(timeout=1)
        for stream in (proc.stdin, proc.stdout):
            if stream is not None:
                with contextlib.suppress(OSError):
                    stream.close()

    @staticmethod
    def _read_line(proc: subprocess.Popen[bytes], timeout: float) -> bytes:
        stdout = proc.stdout
        if stdout is None:
            return b""
        fd = stdout.fileno()
        deadline = time.monotonic() + timeout
        data = bytearray()
        while True:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise subprocess.TimeoutExpired(proc.args, timeout)
            ready, _, _ = select.select([fd], [], [], remaining)
            if not ready:
                continue
            chunk = os.read(fd, 65536)
            if not chunk:
                break
            data.extend(chunk)
            if b"\n" in chunk:
                break
        if b"\n" in data:
            return bytes(data.split(b"\n", 1)[0])
        return bytes(data)

    def call(self, request: dict[str, object]) -> dict[str, object]:
        payload = (json.dumps(request) + "\n").encode("utf-8")
        raw_env = os.environ.copy()
        if self._env_override is not None:
            raw_env.update(self._env_override)
        cwd = self._cwd_override or str(Path.cwd())
        proc = self._proc
        if (
            proc is None
            or proc.poll() is not None
            or self._raw_env != raw_env
            or self._cwd != cwd
        ):
            proc = self._start(raw_env, cwd)
        try:
            if proc.stdin is None:
                return {"ok": False, "error": "worker has no stdin"}
            view = memoryview(payload)
            while view:
                written = os.write(proc.stdin.fileno(), view)
                view = view[written:]
            line = self._read_line(proc, _WORKER_TIMEOUT)
        except subprocess.TimeoutExpired:
            self._close()
            raise
        except OSError as error:
            self._close()
            return {
                "ok": False,
                "error": f"worker transport: {type(error).__name__}: {error}",
            }
        if not line:
            code = proc.poll()
            self._close()
            return {
                "ok": False,
                "error": f"worker exited {code if code is not None else 1}",
            }
        try:
            answer = json.loads(line.decode("utf-8"))
        except Exception as error:  # noqa: BLE001
            self._close()
            return {"ok": False, "error": f"worker returned malformed JSON: {error}"}
        if not isinstance(answer, dict):
            return {
                "ok": False,
                "error": "worker returned malformed JSON: not an object",
            }
        return cast("dict[str, object]", answer)


class ToolFunction:
    """One callable exposed as `tools.<namespace>.<name>`."""

    __slots__ = (
        "_docstring",
        "_signature",
        "_worker",
        "attribute",
        "binding",
        "description",
        "directory",
        "function",
        "module",
        "network",
        "roots",
        "subprocess",
    )

    def __init__(
        self,
        binding: str,
        function: object,
        description: str,
        *,
        network: bool,
        subprocess: bool,
        roots: tuple[dict[str, object], ...] = (),
        directory: str = "",
        module: str = "",
        attribute: str = "",
        worker: _PackageWorker | None = None,
    ) -> None:
        self.binding = binding
        self.function = function
        self.description = description
        self.network = network
        self.subprocess = subprocess
        self.roots = roots
        self.directory = directory
        self.module = module
        self.attribute = attribute
        self._worker = worker if worker is not None else _PackageWorker(directory)
        target_doc = inspect.getdoc(function) if callable(function) else None
        self._docstring = target_doc or description
        try:
            self._signature = (
                inspect.signature(function) if callable(function) else None
            )
        except TypeError, ValueError:
            self._signature = None

    @property
    @override
    def __doc__(self) -> str:
        """The target function's docstring, or the manifest description."""
        return self._docstring

    @property
    def __signature__(self) -> inspect.Signature | None:
        """The target function's signature, as an `inspect.Signature`."""
        return self._signature

    def __call__(self, *args: object, **kwargs: object) -> Any:
        from automata_runtime.policy import audit as policy_audit  # noqa: PLC0415

        scope = {
            "name": self.binding,
            "roots": list(self.roots),
            "network": self.network,
            "subprocess": self.subprocess,
        }
        request: dict[str, object] = {
            "directory": self.directory,
            "module": self.module,
            "attribute": self.attribute,
            "args": list(args),
            "kwargs": kwargs,
            "scope": scope,
        }
        try:
            with policy_audit.expected("repl-tool-worker"):
                answer = self._worker.call(request)
        except Exception as error:
            _lifecycle(
                "call_failed",
                binding=self.binding,
                detail=f"{type(error).__name__}: {error}",
            )
            raise ReplToolError(
                self.binding, f"{type(error).__name__}: {error}"
            ) from error
        if not answer.get("ok"):
            detail = str(answer.get("error", "tool call failed"))
            _lifecycle("call_failed", binding=self.binding, detail=detail)
            raise ReplToolError(self.binding, detail)
        _lifecycle("call_completed", binding=self.binding)
        return answer.get("value")

    @override
    def __repr__(self) -> str:
        return f"<repl-tool {self.binding}>"


class ToolNamespace:
    """The `tools.<namespace>` object for one package."""

    __slots__ = ("_members", "_prompt", "description", "name")

    def __init__(self, name: str, description: str, prompt: str = "") -> None:
        self.name = name
        self.description = description
        self._prompt = prompt
        self._members: dict[str, ToolFunction] = {}

    @property
    def __prompt__(self) -> str:
        """The hand-written module prompt for this package."""
        return self._prompt

    def _add(self, name: str, function: ToolFunction) -> None:
        self._members[name] = function

    def __getattr__(self, name: str) -> ToolFunction:
        try:
            return self._members[name]
        except KeyError as error:
            raise AttributeError(name) from error

    @override
    def __dir__(self) -> list[str]:
        return sorted(set(super().__dir__()) | set(self._members))

    @override
    def __repr__(self) -> str:
        names = ", ".join(sorted(self._members))
        return f"<repl-tool namespace {self.name}: {names}>"


class ToolsRoot:
    """The `tools` binding: one attribute per package namespace."""

    __slots__ = ("_namespaces",)

    def __init__(self) -> None:
        self._namespaces: dict[str, ToolNamespace] = {}

    @property
    def namespaces(self) -> tuple[str, ...]:
        """The bound namespace names."""
        return tuple(sorted(self._namespaces))

    def _add(self, namespace: ToolNamespace) -> None:
        self._namespaces[namespace.name] = namespace

    def __getattr__(self, name: str) -> ToolNamespace:
        try:
            return self._namespaces[name]
        except KeyError as error:
            raise AttributeError(name) from error

    @override
    def __dir__(self) -> list[str]:
        return sorted(set(super().__dir__()) | set(self._namespaces))

    @override
    def __repr__(self) -> str:
        names = ", ".join(sorted(self._namespaces))
        return f"<tools: {names}>"


def _descriptor_from_env() -> list[dict[str, object]] | None:
    raw = os.environ.get(_ENV)
    if raw is None or raw == "":
        return None
    try:
        value = json.loads(raw)
    except json.JSONDecodeError as error:
        sys.stderr.write(
            f"automata_runtime.tools: AUTOMATA_REPL_TOOLS is not JSON: {error}\n"
        )
        return []
    if not isinstance(value, list):
        sys.stderr.write("automata_runtime.tools: AUTOMATA_REPL_TOOLS is not a list\n")
        return []
    return [item for item in value if isinstance(item, dict)]


def _manifest_packages() -> list[dict[str, object]]:
    roots: list[tuple[Path, int]] = []
    marker = Path.cwd() / ".automata"
    roots.extend(
        (candidate, 0)
        for candidate in (marker / "tools", marker / "repl-tools")
        if candidate.is_dir()
    )
    automata_home = os.environ.get("AUTOMATA_HOME")
    user_root = (
        Path(automata_home)
        if automata_home is not None and automata_home != ""
        else Path.home() / ".automata"
    )
    roots.extend(
        (candidate, 1)
        for candidate in (user_root / "tools", user_root / "repl-tools")
        if candidate.is_dir()
    )
    xdg = os.environ.get("XDG_CONFIG_HOME")
    legacy_user = (
        (Path(xdg) / "automata" / "repl-tools")
        if xdg is not None and xdg != ""
        else (Path.home() / ".config" / "automata" / "repl-tools")
    )
    if legacy_user.is_dir():
        roots.append((legacy_user, 1))
    bundled_env = os.environ.get("AUTOMATA_BUNDLED_TOOLS")
    if bundled_env is not None and bundled_env.strip():
        bundled = Path(bundled_env)
        if bundled.is_dir():
            roots.append((bundled, 2))
    seen: set[str] = set()
    packages: list[dict[str, object]] = []
    for root, _priority in roots:
        try:
            entries = sorted(root.iterdir(), key=lambda entry: entry.name)
        except OSError as error:
            sys.stderr.write(f"automata_runtime.tools: cannot read {root}: {error}\n")
            continue
        for directory in entries:
            manifest = directory / "tool.toml"
            if not directory.is_dir() or not manifest.is_file():
                continue
            try:
                with manifest.open("rb") as handle:
                    parsed = tomllib.load(handle)
                package = parsed.get("package")
                tools = parsed.get("tools")
                if not isinstance(package, dict) or not isinstance(tools, dict):
                    raise ValueError("missing [package] or [tools]")
                name = package.get("name")
                namespace = package.get("namespace") or (
                    name.replace("-", "_") if isinstance(name, str) else None
                )
                if not isinstance(namespace, str) or not namespace.isidentifier():
                    raise ValueError("namespace is not a Python identifier")
                if namespace in _RESERVED:
                    raise ValueError(f"namespace {namespace!r} is reserved")
                if not isinstance(name, str) or name in seen:
                    continue
                declared: list[dict[str, object]] = []
                for tool_name, raw in tools.items():
                    if not isinstance(raw, dict) or not isinstance(
                        raw.get("entry"), str
                    ):
                        raise ValueError(f"tool {tool_name!r} has no entry")
                    module, sep, attribute = raw["entry"].partition(":")
                    if not sep or not module or not attribute.isidentifier():
                        raise ValueError(
                            f"tool {tool_name!r} entry is not module:attribute"
                        )
                    declared.append(
                        {
                            "name": tool_name,
                            "module": module,
                            "attribute": attribute,
                            "description": str(raw.get("description", "")),
                        }
                    )
                if not declared:
                    raise ValueError("package declares no tools")
                permissions = parsed.get("permissions", {})
                if not isinstance(permissions, dict):
                    permissions = {}
                filesystem = []
                for grant in permissions.get("filesystem", []) or []:
                    if isinstance(grant, str) and ":" in grant:
                        access, path = grant.split(":", 1)
                        filesystem.append({"access": access, "path": path})
                packages.append(
                    {
                        "name": name,
                        "namespace": namespace,
                        "description": str(package.get("description", "")),
                        "directory": str(directory.resolve()),
                        "permissions": {
                            "filesystem": filesystem,
                            "network": bool(permissions.get("network", False)),
                            "subprocess": bool(permissions.get("subprocess", False)),
                        },
                        "tools": declared,
                    }
                )
                seen.add(name)
            except Exception as error:  # noqa: BLE001 - isolate a broken package
                sys.stderr.write(f"automata_runtime.tools: {manifest}: {error}\n")
    return packages


def _load_function(directory: Path, module_name: str, attribute: str) -> object:
    entry = Path(directory)
    text = str(entry)
    inserted = text not in sys.path
    if inserted:
        sys.path.insert(0, text)
    try:
        module = importlib.import_module(module_name)
    finally:
        if inserted:
            with contextlib.suppress(ValueError):
                sys.path.remove(text)
    return getattr(module, attribute)


def install() -> ToolsRoot:
    """Build the `tools` binding for this process from the host descriptor."""
    root = ToolsRoot()
    packages = _descriptor_from_env()
    if packages is None:
        packages = _manifest_packages()
    from automata_runtime import skill_paths  # noqa: PLC0415
    from automata_runtime.policy import audit as policy_audit  # noqa: PLC0415
    from automata_runtime.policy import imports as policy_imports  # noqa: PLC0415

    roots: list[str] = []
    modules: list[str] = []
    admitted: list[dict[str, object]] = []
    for package in packages:
        try:
            namespace = package.get("namespace")
            directory = package.get("directory")
            tools = package.get("tools")
            if not isinstance(namespace, str) or not isinstance(directory, str):
                raise ValueError("package needs namespace and directory")
            if not isinstance(tools, list):
                raise ValueError("package tools must be a list")
            if namespace in _RESERVED or not namespace.isidentifier():
                raise ValueError(f"invalid namespace {namespace!r}")
            if namespace in root._namespaces:  # noqa: SLF001
                continue
            requirements = package.get("requirements", [])
            if isinstance(requirements, list) and requirements:
                raise ValueError(
                    "requirements are not supported by this runtime: "
                    + ", ".join(str(r) for r in requirements)
                )
            for raw in tools:
                if not isinstance(raw, dict):
                    raise ValueError("tool entry is not an object")
                name = raw.get("name")
                module = raw.get("module")
                if not all(isinstance(part, str) and part for part in (name, module)):
                    raise ValueError("tool needs name and module")
                if not name.isidentifier():
                    raise ValueError(f"tool name {name!r} is not an identifier")
                roots.append(str(Path(directory).resolve()))
                modules.append(module.split(".")[0])
            admitted.append(package)
        except Exception as error:  # noqa: BLE001 - isolate a broken package
            sys.stderr.write(
                f"automata_runtime.tools: {package.get('name', '?')}: {error}\n"
            )
            _lifecycle(
                "package_refused",
                package=str(package.get("name", "?")),
                detail=str(error),
            )
    # The audit hook is installed before new_namespace builds the bindings, so
    # the module roots must be admitted before the first tool module is loaded.
    skill_paths.allow_roots(roots)
    policy_imports.allow_roots(roots, modules)
    for package in admitted:
        try:
            namespace = str(package["namespace"])
            directory = Path(str(package["directory"]))
            tools = package["tools"]
            assert isinstance(tools, list)  # noqa: S101
            space = ToolNamespace(
                namespace,
                str(package.get("description", "")),
                str(package.get("prompt") or package.get("description", "")),
            )
            permissions = package.get("permissions", {})
            if not isinstance(permissions, dict):
                permissions = {}
            network_allowed = bool(permissions.get("network", False))
            subprocess_allowed = bool(permissions.get("subprocess", False))
            roots: list[dict[str, object]] = []
            for grant in permissions.get("filesystem", []) or []:
                if not isinstance(grant, dict):
                    continue
                raw_path = grant.get("path")
                access = grant.get("access", "read")
                if not isinstance(raw_path, str):
                    continue
                cleaned = raw_path.rstrip("*").rstrip("/")
                cleaned = cleaned.removeprefix("./")
                if cleaned in ("", "."):
                    resolved = Path.cwd().resolve()
                else:
                    resolved = (Path.cwd() / cleaned).resolve()
                roots.append({"path": str(resolved), "write": access == "write"})
            if not roots:
                session = os.environ.get("AUTOMATA_SESSION_DIR")
                if session is not None and session != "":
                    roots.append({"path": str(Path(session).resolve()), "write": False})
            worker = _PackageWorker(str(directory.resolve()))
            for raw in tools:
                assert isinstance(raw, dict)  # noqa: S101
                name = raw.get("name")
                module = raw.get("module")
                attribute = raw.get("attribute")
                assert (  # noqa: S101
                    isinstance(name, str)
                    and isinstance(module, str)
                    and isinstance(attribute, str)
                )
                # Installing a tool imports its Python source while the
                # cell's code window is still open. That open is the runtime
                # acting for the tool package, not the cell reaching past the
                # audit policy: mark it expected so the hook allows the load.
                with policy_audit.expected("repl-tool-install"):
                    function = _load_function(directory, module, attribute)
                space._add(  # noqa: SLF001
                    name,
                    ToolFunction(
                        f"tools.{namespace}.{name}",
                        function,
                        str(raw.get("description", "")),
                        network=network_allowed,
                        subprocess=subprocess_allowed,
                        roots=tuple(roots),
                        directory=str(directory),
                        module=module,
                        attribute=attribute,
                        worker=worker,
                    ),
                )
            root._add(space)  # noqa: SLF001
            _lifecycle(
                "package_bound",
                package=str(package.get("name", "?")),
                namespace=namespace,
            )
        except Exception as error:  # noqa: BLE001 - isolate a broken package
            sys.stderr.write(
                f"automata_runtime.tools: {package.get('name', '?')}: {error}\n"
            )
            _lifecycle(
                "package_refused",
                package=str(package.get("name", "?")),
                detail=str(error),
            )
    return root
