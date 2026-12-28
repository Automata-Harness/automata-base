# SPDX-License-Identifier: MIT OR Apache-2.0
# ruff: noqa: BLE001, C901, D101, D107, EM101, EM102, PERF401, PLR0912, PLR0913, PLR0915, TRY003, TRY004, TRY301
"""Generationed REPL-Tools snapshot staging and dynamic proxy metadata (T-28).

The host keeps one immutable snapshot per committed tool generation. A reload
stages descriptors and fresh module imports off to the side; any manifest,
syntax, import or contract failure rejects the whole stage and keeps the old
snapshot callable. Committed snapshots carry prompt text and generated stub
text derived from the same tool table so catalog, prompt and stubs cannot drift.
"""

from __future__ import annotations

import hashlib
import importlib
import inspect
import json
import os
import shutil
import sys
import tomllib
from dataclasses import dataclass, field
from pathlib import Path
from typing import TYPE_CHECKING

from automata_runtime.automata_api_spec import UNSET, ParameterSpec, ToolSpec
from automata_runtime.repl_tools import (
    ToolFunction,
    _load_function,
    _PackageWorker,
)
from automata_runtime.repl_tools_declarations import (
    parse_bash_patterns,
    parse_gitignore_paths,
)

if TYPE_CHECKING:
    from collections.abc import Callable, Iterable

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


@dataclass(slots=True)
class PackageRuntime:
    namespace: str
    directory: Path
    tools: dict[str, ToolFunction]
    prompt: str = ""


@dataclass(slots=True)
class ReplToolMeta:
    canonical: str
    namespace: str
    name: str
    description: str
    spec: ToolSpec
    signature: str
    module: str
    attribute: str
    content_hash: str
    generation: int


@dataclass(slots=True)
class ReplToolsSnapshot:
    generation: int
    id: str
    hash: str
    descriptors: list[dict[str, object]]
    packages: dict[str, PackageRuntime]
    tools: dict[str, ReplToolMeta]
    removed: dict[str, str]
    diagnostics: list[dict[str, object]]
    prompt: str
    stubs: dict[str, str]
    content_hashes: dict[str, str] = field(default_factory=dict)


class ReplToolsStageError(RuntimeError):
    def __init__(self, diagnostics: list[dict[str, object]]) -> None:
        self.diagnostics = diagnostics
        first = diagnostics[0] if diagnostics else {"message": "stage failed"}
        super().__init__(str(first.get("message", "stage failed")))


def _reserved(name: str) -> bool:
    return name in _RESERVED or not name.isidentifier()


def _parse_manifest(directory: Path) -> dict[str, object]:
    manifest = directory / "tool.toml"
    if not manifest.is_file():
        raise ValueError(f"package directory has no tool.toml: {directory}")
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
    if not isinstance(name, str) or not name:
        raise ValueError("package name is required")
    if not isinstance(namespace, str) or _reserved(namespace):
        raise ValueError(f"invalid namespace {namespace!r}")
    requirements = package.get("requirements", [])
    if isinstance(requirements, list) and requirements:
        raise ValueError(
            "requirements are not supported by this runtime: "
            + ", ".join(str(item) for item in requirements)
        )
    declared: list[dict[str, object]] = []
    for tool_name, raw in tools.items():
        if not isinstance(tool_name, str) or not tool_name.isidentifier():
            raise ValueError(f"tool name {tool_name!r} is not an identifier")
        if not isinstance(raw, dict) or not isinstance(raw.get("entry"), str):
            raise ValueError(f"tool {tool_name!r} has no entry")
        module, sep, attribute = raw["entry"].partition(":")
        if not sep or not module or not attribute.isidentifier():
            raise ValueError(f"tool {tool_name!r} entry is not module:attribute")
        deny_bash = parse_bash_patterns(raw.get("deny_bash", []), f"tool {tool_name!r}")
        declared.append(
            {
                "name": tool_name,
                "module": module,
                "attribute": attribute,
                "description": str(raw.get("description", "")),
                "deny_bash": deny_bash,
            }
        )
    if not declared:
        raise ValueError("package declares no tools")
    gitignore = parse_gitignore_paths(package.get("gitignore", []), "package")
    permissions = parsed.get("permissions", {})
    if not isinstance(permissions, dict):
        permissions = {}
    filesystem: list[dict[str, str]] = []
    for grant in permissions.get("filesystem", []) or []:
        if isinstance(grant, str) and ":" in grant:
            access, path = grant.split(":", 1)
            filesystem.append({"access": access, "path": path})
    return {
        "name": name,
        "namespace": namespace,
        "version": str(package.get("version", "0.0.0")),
        "description": str(package.get("description", "")),
        "prompt": str(package.get("prompt", "")),
        "directory": str(directory.resolve()),
        "gitignore": gitignore,
        "permissions": {
            "filesystem": filesystem,
            "network": bool(permissions.get("network", False)),
            "subprocess": bool(permissions.get("subprocess", False)),
        },
        "tools": declared,
    }


def _package_roots(workspace_root: Path, bundled_tools: Path | None) -> list[Path]:
    roots: list[Path] = []
    marker = workspace_root / ".automata"
    for candidate in (marker / "tools", marker / "repl-tools"):
        if candidate.is_dir():
            roots.append(candidate)
    automata_home = os.environ.get("AUTOMATA_HOME")
    user_root = (
        Path(automata_home)
        if automata_home is not None and automata_home != ""
        else Path.home() / ".automata"
    )
    for candidate in (user_root / "tools", user_root / "repl-tools"):
        if candidate.is_dir():
            roots.append(candidate)
    env_bundled = os.environ.get("AUTOMATA_BUNDLED_TOOLS")
    if bundled_tools is not None and bundled_tools.is_dir():
        roots.append(bundled_tools)
    elif env_bundled is not None and env_bundled.strip() != "":
        candidate = Path(env_bundled)
        if candidate.is_dir():
            roots.append(candidate)
    else:
        default_bundled = (
            Path(__file__).resolve().parents[2] / "extensions" / "repl-tools"
        )
        if default_bundled.is_dir():
            roots.append(default_bundled)
    return roots


def discover_packages_strict(
    workspace_root: Path,
    bundled_tools: Path | None,
) -> tuple[list[dict[str, object]], list[dict[str, object]]]:
    """Discover all packages, returning descriptors and typed diagnostics."""
    descriptor = os.environ.get("AUTOMATA_REPL_TOOLS")
    if descriptor is not None and descriptor != "":
        try:
            parsed = json.loads(descriptor)
        except json.JSONDecodeError as error:
            return [], [
                {
                    "component": "repl_tools",
                    "file": "AUTOMATA_REPL_TOOLS",
                    "tool": "",
                    "message": f"AUTOMATA_REPL_TOOLS is not JSON: {error}",
                }
            ]
        if not isinstance(parsed, list):
            return [], [
                {
                    "component": "repl_tools",
                    "file": "AUTOMATA_REPL_TOOLS",
                    "tool": "",
                    "message": "AUTOMATA_REPL_TOOLS is not a list",
                }
            ]
        return [item for item in parsed if isinstance(item, dict)], []
    packages: list[dict[str, object]] = []
    diagnostics: list[dict[str, object]] = []
    seen: set[str] = set()
    for root in _package_roots(workspace_root, bundled_tools):
        try:
            entries = sorted(root.iterdir(), key=lambda entry: entry.name)
        except OSError as error:
            diagnostics.append(
                {
                    "component": "repl_tools",
                    "file": str(root),
                    "tool": "",
                    "message": f"cannot read root: {error}",
                }
            )
            continue
        for directory in entries:
            if not directory.is_dir() or not (directory / "tool.toml").is_file():
                continue
            manifest = directory / "tool.toml"
            try:
                package = _parse_manifest(directory)
            except Exception as error:
                diagnostics.append(
                    {
                        "component": "repl_tools",
                        "file": str(manifest),
                        "tool": directory.name,
                        "message": str(error),
                    }
                )
                continue
            name = str(package.get("name"))
            if name in seen:
                continue
            seen.add(name)
            packages.append(package)
    return packages, diagnostics


def package_content_hash(directory: object) -> str:
    """Hash package files, ignoring bytecode/cache churn."""
    if not isinstance(directory, str) or not directory:
        return hashlib.sha256(json.dumps({"missing": directory}).encode()).hexdigest()
    root = Path(directory)
    if not root.is_dir():
        return hashlib.sha256(json.dumps({"missing": directory}).encode()).hexdigest()
    digest = hashlib.sha256()
    try:
        paths = sorted(root.rglob("*"))
    except OSError:
        return hashlib.sha256(
            json.dumps({"unreadable": directory}).encode()
        ).hexdigest()
    for path in paths:
        if not path.is_file():
            continue
        relative = path.relative_to(root).as_posix()
        if relative.startswith("__pycache__/") or relative.endswith(".pyc"):
            continue
        if relative.endswith((".pyo", ".pyd")):
            continue
        try:
            data = path.read_bytes()
        except OSError:
            continue
        digest.update(relative.encode("utf-8"))
        digest.update(b"\0")
        digest.update(data)
        digest.update(b"\0")
    return digest.hexdigest()


def _spec_parameters(signature: inspect.Signature) -> tuple[ParameterSpec, ...]:
    parameters: list[ParameterSpec] = []
    for parameter in signature.parameters.values():
        if parameter.kind in (
            inspect.Parameter.VAR_POSITIONAL,
            inspect.Parameter.VAR_KEYWORD,
        ):
            raise ValueError(
                f"variadic parameter {parameter.name!r} is not a typed REPL-Tool contract"
            )
        annotation = (
            "object"
            if parameter.annotation is inspect.Parameter.empty
            else str(parameter.annotation)
        )
        keyword_only = parameter.kind == inspect.Parameter.KEYWORD_ONLY
        if parameter.default is inspect.Parameter.empty:
            parameters.append(
                ParameterSpec(
                    parameter.name,
                    annotation,
                    description="",
                    keyword_only=keyword_only,
                )
            )
        else:
            default = UNSET if type(parameter.default) is object else parameter.default
            parameters.append(
                ParameterSpec(
                    parameter.name,
                    annotation,
                    default,
                    "",
                    keyword_only=keyword_only,
                )
            )
    return tuple(parameters)


def _stable_signature(signature: inspect.Signature) -> str:
    """Render a signature without address-bearing sentinel defaults."""
    rendered = str(signature)
    for parameter in signature.parameters.values():
        if type(parameter.default) is object:
            rendered = rendered.replace(repr(parameter.default), "...")
    return rendered


def _fresh_import(package_dir: Path, module_name: str, attribute: str) -> object:
    top = module_name.split(".", maxsplit=1)[0]
    for name in list(sys.modules):
        if name == top or name.startswith(top + "."):
            del sys.modules[name]
    # A same-second rewrite with unchanged byte size would otherwise satisfy
    # Python's pyc freshness check and serve the previous generation.
    for cache in package_dir.rglob("__pycache__"):
        if cache.is_dir():
            shutil.rmtree(cache, ignore_errors=True)
    importlib.invalidate_caches()
    return _load_function(package_dir, module_name, attribute)


def _cleanup_imports(package_dirs: Iterable[Path]) -> None:
    roots = [directory.resolve() for directory in package_dirs]
    for name in list(sys.modules):
        module = sys.modules.get(name)
        origin = getattr(module, "__file__", None)
        if origin is None:
            continue
        try:
            resolved = Path(origin).resolve()
        except OSError, ValueError:
            continue
        if any(resolved.is_relative_to(root) for root in roots):
            del sys.modules[name]


def _snapshot_hash(
    descriptors: list[dict[str, object]],
    content_hashes: dict[str, str],
    tools: dict[str, ReplToolMeta],
) -> str:
    payload = {
        "packages": [
            {
                "namespace": str(package.get("namespace", "")),
                "name": str(package.get("name", "")),
                "content_hash": content_hashes.get(
                    str(package.get("namespace", "")), ""
                ),
            }
            for package in descriptors
        ],
        "tools": [
            {
                "canonical": meta.canonical,
                "signature": meta.signature,
                "description": meta.description,
            }
            for meta in sorted(tools.values(), key=lambda item: item.canonical)
        ],
    }
    encoded = json.dumps(payload, sort_keys=True, separators=(",", ":")).encode()
    return hashlib.sha256(encoded).hexdigest()


def _build_prompt(
    packages: dict[str, PackageRuntime],
    tools: dict[str, ReplToolMeta],
    snapshot_id: str,
) -> str:
    lines = [
        f"Python terminals expose the pre-bound automata package (REPL-Tools generation {snapshot_id}).",
        "Call canonical automata.<module>.<tool> functions without identity arguments.",
    ]
    for namespace in sorted(packages):
        package = packages[namespace]
        lines.append(f"## automata.{namespace}")
        if package.prompt.strip():
            lines.append(package.prompt.strip())
        else:
            for meta in sorted(
                (item for item in tools.values() if item.namespace == namespace),
                key=lambda item: item.name,
            ):
                lines.append(f"- {meta.canonical}{meta.signature}: {meta.description}")
    return "\n".join(lines)


def _stub_default(parameter: ParameterSpec) -> str:
    if parameter.required:
        return ""
    if parameter.unset:
        return " = ..."
    return f" = {parameter.default!r}"


def _build_stubs(tools: dict[str, ReplToolMeta], snapshot_id: str) -> dict[str, str]:
    namespaces: dict[str, list[ReplToolMeta]] = {}
    for meta in tools.values():
        namespaces.setdefault(meta.namespace, []).append(meta)
    stubs: dict[str, str] = {}
    for namespace in sorted(namespaces):
        lines = [
            "# SPDX-License-Identifier: MIT OR Apache-2.0",
            f'"""Canonical automata.{namespace} tools (generated from {snapshot_id}; do not edit)."""',
            "",
            "from __future__ import annotations",
            "",
        ]
        metas = sorted(namespaces[namespace], key=lambda item: item.name)
        lines.append("__all__ = [")
        for meta in metas:
            lines.append(f'    "{meta.name}",')
        lines.append("]")
        lines.append("")
        for meta in metas:
            params = []
            for parameter in meta.spec.parameters:
                prefix = "*" if parameter.keyword_only else ""
                params.append(
                    f"{prefix}{parameter.name}: {parameter.annotation}{_stub_default(parameter)}"
                )
            signature = ", ".join(params)
            lines.append(f"def {meta.name}({signature}) -> object:")
            lines.append(f'    """{meta.description.replace(chr(34), chr(39))}"""')
            lines.append("    return ...")
            lines.append("")
        stubs[namespace] = "\n".join(lines).rstrip() + "\n"
    return stubs


def stage_snapshot(
    descriptors: list[dict[str, object]],
    *,
    workspace_root: Path,
    session_dir: Path | None,
    generation: int,
    previous: ReplToolsSnapshot | None,
    strict: bool,
    trusted: set[str] | None = None,
    discovery_diagnostics: list[dict[str, object]] | None = None,
    content_hash: Callable[[object], str] = package_content_hash,
) -> ReplToolsSnapshot:
    """Build one immutable snapshot or reject the whole stage."""
    diagnostics = list(discovery_diagnostics or [])
    packages: dict[str, PackageRuntime] = {}
    tools: dict[str, ReplToolMeta] = {}
    content_hashes: dict[str, str] = {}
    stage_dirs: list[Path] = []
    if strict and diagnostics:
        raise ReplToolsStageError(diagnostics)
    for package in descriptors:
        try:
            namespace = package.get("namespace")
            directory = package.get("directory")
            raw_tools = package.get("tools")
            if not isinstance(namespace, str) or _reserved(namespace):
                raise ValueError(f"invalid namespace {namespace!r}")
            if not isinstance(directory, str) or not Path(directory).is_dir():
                raise ValueError(f"package directory is unavailable: {directory!r}")
            if not isinstance(raw_tools, list) or not raw_tools:
                raise ValueError("package tools must be a non-empty list")
            if trusted is not None and namespace not in trusted:
                raise ValueError(
                    f"package {namespace!r} is not trusted in this generation"
                )
            package_dir = Path(directory).resolve()
            stage_dirs.append(package_dir)
            content_hash_value = content_hash(str(package_dir))
            content_hashes[namespace] = content_hash_value
            permissions = package.get("permissions", {})
            if not isinstance(permissions, dict):
                permissions = {}
            roots: list[dict[str, object]] = []
            for grant in permissions.get("filesystem", []) or []:
                if not isinstance(grant, dict):
                    continue
                raw_path = grant.get("path")
                access = grant.get("access", "read")
                if not isinstance(raw_path, str):
                    continue
                if Path(raw_path).is_absolute():
                    resolved = Path(raw_path).resolve()
                else:
                    cleaned = raw_path.rstrip("*").rstrip("/")
                    cleaned = cleaned.removeprefix("./")
                    resolved = (
                        workspace_root
                        if cleaned in ("", ".")
                        else (workspace_root / cleaned).resolve()
                    )
                roots.append({"path": str(resolved), "write": access == "write"})
            if not roots and session_dir is not None:
                roots.append({"path": str(session_dir), "write": False})
            env: dict[str, str] = {"AUTOMATA_WORKSPACE_ROOT": str(workspace_root)}
            if session_dir is not None:
                env["AUTOMATA_SESSION_DIR"] = str(session_dir)
            worker = _PackageWorker(str(package_dir), cwd=str(workspace_root), env=env)
            bound: dict[str, ToolFunction] = {}
            for raw in raw_tools:
                if not isinstance(raw, dict):
                    raise ValueError("tool entry is not an object")
                name = raw.get("name")
                module = raw.get("module")
                attribute = raw.get("attribute")
                if not all(
                    isinstance(part, str) and part for part in (name, module, attribute)
                ):
                    raise ValueError("tool needs name, module and attribute")
                if not name.isidentifier():
                    raise ValueError(f"tool name {name!r} is not an identifier")
                canonical = f"automata.{namespace}.{name}"
                if canonical in tools:
                    raise ValueError(f"duplicate tool {canonical}")
                try:
                    function = _fresh_import(package_dir, module, attribute)
                except Exception as error:
                    raise ValueError(
                        f"import of {module}:{attribute} failed: {type(error).__name__}: {error}"
                    ) from error
                if not callable(function):
                    raise ValueError(f"{module}:{attribute} is not callable")
                try:
                    signature = inspect.signature(function)
                except (TypeError, ValueError) as error:
                    raise ValueError(
                        f"{module}:{attribute} signature is not inspectable: {error}"
                    ) from error
                description = str(raw.get("description", ""))
                spec = ToolSpec(
                    namespace,
                    str(name),
                    description,
                    "object",
                    _spec_parameters(signature),
                )
                bound[str(name)] = ToolFunction(
                    canonical,
                    function,
                    description,
                    network=bool(permissions.get("network", False)),
                    subprocess=bool(permissions.get("subprocess", False)),
                    roots=tuple(roots),
                    directory=str(package_dir),
                    module=str(module),
                    attribute=str(attribute),
                    worker=worker,
                )
                tools[canonical] = ReplToolMeta(
                    canonical=canonical,
                    namespace=namespace,
                    name=str(name),
                    description=description,
                    spec=spec,
                    signature=_stable_signature(signature),
                    module=str(module),
                    attribute=str(attribute),
                    content_hash=content_hash_value,
                    generation=generation,
                )
            packages[namespace] = PackageRuntime(
                namespace=namespace,
                directory=package_dir,
                tools=bound,
                prompt=str(package.get("prompt", "")),
            )
        except Exception as error:
            _cleanup_imports(stage_dirs)
            diagnostics.append(
                {
                    "component": "repl_tools",
                    "file": str(package.get("directory", "")),
                    "tool": str(package.get("namespace", "")),
                    "message": str(error),
                }
            )
            if strict:
                raise ReplToolsStageError(diagnostics) from error
            packages.pop(str(package.get("namespace", "")), None)
            for canonical in list(tools):
                if canonical.startswith(f"automata.{package.get('namespace', '')}."):
                    del tools[canonical]
    snapshot_hash = _snapshot_hash(descriptors, content_hashes, tools)
    snapshot_id = f"replgen-{snapshot_hash[:12]}"
    removed: dict[str, str] = {}
    if previous is not None:
        new_by_ns: dict[str, list[str]] = {}
        for meta in tools.values():
            new_by_ns.setdefault(meta.namespace, []).append(meta.canonical)
        for canonical in sorted(set(previous.tools) - set(tools)):
            old = previous.tools[canonical]
            replacements = sorted(new_by_ns.get(old.namespace, []))
            hint = (
                "use " + ", ".join(replacements)
                if replacements
                else f"no replacement in automata.{old.namespace}"
            )
            removed[canonical] = (
                f"{canonical} was removed in REPL-Tools generation {generation}; {hint}"
            )
    return ReplToolsSnapshot(
        generation=generation,
        id=snapshot_id,
        hash=snapshot_hash,
        descriptors=descriptors,
        packages=packages,
        tools=tools,
        removed=removed,
        diagnostics=diagnostics,
        prompt=_build_prompt(packages, tools, snapshot_id),
        stubs=_build_stubs(tools, snapshot_id),
        content_hashes=content_hashes,
    )
