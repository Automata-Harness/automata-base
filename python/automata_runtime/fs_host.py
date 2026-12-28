# SPDX-License-Identifier: MIT OR Apache-2.0
# ruff: noqa: EM101, C901, FBT002
"""Workspace-confined filesystem tools for the canonical `automata.fs` module.

The host runs these daemon-side, so every path is resolved and checked against
the workspace root before it is touched. The optional authorize hook lets the
daemon attach its permission broker; the default enforces containment only.
"""

from __future__ import annotations

import ast
import contextlib
import difflib
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
import tomllib
from collections.abc import Callable
from pathlib import Path

from automata_runtime.automata_api import AutomataToolError

Authorize = Callable[[str, str], None]


def _error(code: str, message: str) -> AutomataToolError:
    return AutomataToolError(code, message)


def _require_text(value: object, label: str) -> str:
    if not isinstance(value, str) or not value:
        raise _error("tool.invalid_argument", f"{label} must be a non-empty string")
    if "\x00" in value:
        raise _error("tool.invalid_argument", f"{label} contains a NUL byte")
    return value


def _require_int(
    value: object, label: str, *, minimum: int, maximum: int | None = None
) -> int:
    if isinstance(value, bool) or not isinstance(value, int):
        raise _error("tool.invalid_argument", f"{label} must be an integer")
    if value < minimum or (maximum is not None and value > maximum):
        bound = f"{minimum}..{maximum}" if maximum is not None else f">= {minimum}"
        raise _error("tool.invalid_argument", f"{label} must be {bound}")
    return value


MAX_DIFF_CHARS = 12_000


def _format_command(path: Path) -> list[str] | None:
    """Return a direct-argv formatter command when one is available."""
    if path.suffix != ".py":
        return None
    candidate = Path(sys.executable).parent / "ruff"
    if candidate.is_file():
        return [str(candidate), "format", "--quiet", str(path)]
    found = shutil.which("ruff")
    if found is not None:
        return [found, "format", "--quiet", str(path)]
    return None


def _lint_text(path: Path, text: str) -> dict[str, object]:
    """Run an in-process syntax lint appropriate for the file suffix."""
    diagnostics: list[str] = []
    tool = "none"
    try:
        if path.suffix == ".py":
            tool = "python-ast"
            ast.parse(text)
        elif path.suffix == ".json":
            tool = "json"
            json.loads(text)
        elif path.suffix == ".toml":
            tool = "tomllib"
            tomllib.loads(text)
    except (
        SyntaxError,
        ValueError,
        json.JSONDecodeError,
        tomllib.TOMLDecodeError,
    ) as error:
        diagnostics.append(f"{type(error).__name__}: {error}")
    return {"ok": not diagnostics, "tool": tool, "diagnostics": diagnostics}


def _unified_diff(relative: str, before: str, after: str) -> tuple[str, bool]:
    """Build a bounded unified diff and report truncation."""
    lines = list(
        difflib.unified_diff(
            before.splitlines(keepends=True),
            after.splitlines(keepends=True),
            fromfile=f"a/{relative}",
            tofile=f"b/{relative}",
        )
    )
    text = "".join(lines)
    if len(text) <= MAX_DIFF_CHARS:
        return text, False
    return text[:MAX_DIFF_CHARS], True


class WorkspaceFs:
    """Workspace-relative filesystem operations behind `automata.fs`."""

    def __init__(self, root: str | Path, authorize: Authorize | None = None) -> None:
        """Bind the workspace root and optional permission hook."""
        self.root = Path(root).resolve()
        self._authorize = authorize

    def _check(self, action: str, relative: str) -> None:
        if self._authorize is not None:
            self._authorize(action, relative)

    def _relative(self, resolved: Path) -> str:
        if resolved == self.root:
            return "."
        return resolved.relative_to(self.root).as_posix()

    def _resolve(self, raw: object, *, label: str = "path") -> tuple[Path, str]:
        text = _require_text(raw, label)
        if Path(text).is_absolute():
            raise _error("path.invalid", f"{label} `{text}` must be workspace-relative")
        candidate = (self.root / text).resolve(strict=False)
        if candidate != self.root and self.root not in candidate.parents:
            raise _error(
                "path.outside_workspace", f"{label} `{text}` escapes the workspace"
            )
        return candidate, self._relative(candidate)

    def _existing(self, raw: object, *, label: str = "path") -> tuple[Path, str]:
        resolved, relative = self._resolve(raw, label=label)
        if not resolved.exists() and not resolved.is_symlink():
            raise _error("path.not_found", f"{relative} does not exist")
        return resolved, relative

    def list_entries(self, path: object = ".") -> list[dict[str, object]]:
        """List one workspace directory sorted by name."""
        resolved, relative = self._existing(path)
        self._check("fs.list", relative)
        if not resolved.is_dir():
            raise _error("path.invalid", f"{relative} is not a directory")
        entries: list[dict[str, object]] = []
        try:
            children = sorted(resolved.iterdir(), key=lambda item: item.name)
        except OSError as error:
            raise _error("tool.failed", f"cannot list {relative}: {error}") from error
        for child in children:
            try:
                metadata = child.lstat()
            except OSError:
                continue
            if child.is_symlink():
                kind = "symlink"
            elif child.is_dir():
                kind = "directory"
            else:
                kind = "file"
            entries.append(
                {"name": child.name, "kind": kind, "bytes": metadata.st_size}
            )
        return entries[:10_000]

    def read(self, path: object, offset: object = 0, limit: object = 2000) -> str:
        """Read a bounded slice of a workspace text file by line offset."""
        resolved, relative = self._existing(path)
        self._check("fs.read", relative)
        if resolved.is_dir():
            raise _error(
                "path.invalid", f"{relative} is a directory; use automata.fs.list"
            )
        start = _require_int(offset, "offset", minimum=0)
        count = _require_int(limit, "limit", minimum=0, maximum=10_000)
        try:
            text = resolved.read_text(encoding="utf-8")
        except FileNotFoundError as error:
            raise _error("path.not_found", f"{relative} does not exist") from error
        except (OSError, UnicodeDecodeError) as error:
            raise _error("tool.failed", f"cannot read {relative}: {error}") from error
        lines = text.splitlines(keepends=True)
        return "".join(lines[start : start + count])

    def write(self, path: object, content: object) -> dict[str, object]:
        """Write one workspace text file verbatim."""
        resolved, relative = self._resolve(path)
        if not isinstance(content, str):
            raise _error("tool.invalid_argument", "content must be a string")
        self._check("fs.write", relative)
        existed = resolved.exists()
        if existed and resolved.is_dir():
            raise _error("path.invalid", f"{relative} is a directory")
        try:
            resolved.parent.mkdir(parents=True, exist_ok=True)
            resolved.write_text(content, encoding="utf-8")
        except OSError as error:
            raise _error("tool.failed", f"cannot write {relative}: {error}") from error
        data = content.encode("utf-8")
        return {
            "path": relative,
            "bytes": len(data),
            "created": not existed,
            "hash": hashlib.sha256(data).hexdigest(),
        }

    def edit(  # noqa: PLR0912, PLR0915
        self, path: object, old: object, new: object, count: object = 1
    ) -> dict[str, object]:
        """Atomically replace text, format, lint and emit a diff summary."""
        resolved, relative = self._existing(path)
        self._check("fs.edit", relative)
        if resolved.is_dir():
            raise _error("path.invalid", f"{relative} is a directory")
        if not isinstance(old, str) or not old:
            raise _error("tool.invalid_argument", "old must be a non-empty string")
        if not isinstance(new, str):
            raise _error("tool.invalid_argument", "new must be a string")
        limit = _require_int(count, "count", minimum=1, maximum=10_000)
        try:
            text = resolved.read_text(encoding="utf-8")
        except OSError as error:
            raise _error("tool.failed", f"cannot read {relative}: {error}") from error
        occurrences = text.count(old)
        if occurrences == 0:
            raise _error("tool.failed", f"`old` does not occur in {relative}")
        replacements = min(limit, occurrences)
        updated = text.replace(old, new, replacements)
        temporary: Path | None = None
        try:
            with tempfile.NamedTemporaryFile(
                mode="w",
                encoding="utf-8",
                dir=resolved.parent,
                prefix=f".{resolved.name}.",
                suffix=resolved.suffix or ".tmp",
                delete=False,
            ) as handle:
                handle.write(updated)
                temporary = Path(handle.name)
            with contextlib.suppress(OSError):
                temporary.chmod(resolved.stat().st_mode & 0o777)
            format_info: dict[str, object] = {
                "tool": "none",
                "applied": False,
                "status": "skipped",
            }
            command = _format_command(temporary)
            if command is not None:
                try:
                    completed = subprocess.run(  # noqa: S603
                        command,
                        cwd=str(self.root),
                        capture_output=True,
                        text=True,
                        timeout=5,
                        check=False,
                    )
                except (OSError, subprocess.TimeoutExpired) as error:
                    format_info = {
                        "tool": "ruff",
                        "applied": False,
                        "status": "error",
                        "detail": f"{type(error).__name__}: {error}",
                    }
                else:
                    before_format = temporary.read_text(encoding="utf-8")
                    after_format = before_format
                    if completed.returncode == 0:
                        after_format = temporary.read_text(encoding="utf-8")
                    applied = after_format != updated
                    format_info = {
                        "tool": "ruff",
                        "applied": applied,
                        "status": "ok" if completed.returncode == 0 else "error",
                        "detail": completed.stderr.strip()[:512],
                    }
            final_text = temporary.read_text(encoding="utf-8")
            lint_info = _lint_text(resolved, final_text)
            if not lint_info["ok"]:
                raw_diagnostics = lint_info.get("diagnostics")
                diagnostics = (
                    [str(item) for item in raw_diagnostics]
                    if isinstance(raw_diagnostics, list)
                    else ["lint failed"]
                )
                raise _error(
                    "fs.lint_failed",
                    f"{relative}: {'; '.join(diagnostics)}",
                )
            temporary.replace(resolved)
            temporary = None
            data = final_text.encode("utf-8")
            diff_text, diff_truncated = _unified_diff(relative, text, final_text)
            added = sum(
                1
                for line in diff_text.splitlines()
                if line.startswith("+") and not line.startswith("+++")
            )
            removed = sum(
                1
                for line in diff_text.splitlines()
                if line.startswith("-") and not line.startswith("---")
            )
            summary = (
                f"Edited {relative}: {replacements} replacement(s), "
                f"+{added}/-{removed} line(s)"
            )
            return {
                "path": relative,
                "replacements": replacements,
                "bytes": len(data),
                "hash": hashlib.sha256(data).hexdigest(),
                "summary": summary,
                "diff": diff_text,
                "diff_truncated": diff_truncated,
                "formatted": bool(format_info.get("applied", False)),
                "format": format_info,
                "lint": lint_info,
            }
        except OSError as error:
            raise _error("tool.failed", f"cannot write {relative}: {error}") from error
        finally:
            if temporary is not None:
                with contextlib.suppress(OSError):
                    temporary.unlink()

    def delete(self, path: object, recursive: object = False) -> dict[str, object]:
        """Delete one workspace file, symlink or recursively a directory."""
        if not isinstance(recursive, bool):
            raise _error("tool.invalid_argument", "recursive must be a boolean")
        text = _require_text(path, "path")
        if Path(text).is_absolute():
            raise _error("path.invalid", f"path `{text}` must be workspace-relative")
        written = Path(text)
        if written.name in ("", ".", ".."):
            raise _error(
                "path.invalid", f"path `{text}` does not name a removable entry"
            )
        parent_raw = written.parent.as_posix()
        parent, parent_relative = self._resolve(
            "." if parent_raw in ("", ".") else parent_raw, label="path"
        )
        target = parent / written.name
        if target == self.root:
            raise _error("path.invalid", "the workspace root cannot be deleted")
        if not target.exists() and not target.is_symlink():
            raise _error("path.not_found", f"{self._relative(target)} does not exist")
        relative = self._relative(target)
        self._check("fs.delete", parent_relative)
        if not target.is_symlink():
            self._check("fs.delete", relative)
        try:
            if target.is_dir() and not target.is_symlink():
                if not recursive:
                    raise _error(
                        "tool.failed", f"{relative} is a directory; pass recursive=True"
                    )
                shutil.rmtree(target)
            else:
                target.unlink()
        except AutomataToolError:
            raise
        except OSError as error:
            raise _error("tool.failed", f"cannot delete {relative}: {error}") from error
        return {"path": relative, "deleted": True, "recursive": recursive}

    def move(self, source: object, destination: object) -> dict[str, object]:
        """Move one workspace file or directory to another workspace path."""
        src, src_relative = self._existing(source, label="source")
        dst, dst_relative = self._resolve(destination, label="destination")
        if self.root in (src, dst):
            raise _error("path.invalid", "the workspace root cannot be moved")
        self._check("fs.write", src_relative)
        self._check("fs.write", dst_relative)
        try:
            dst.parent.mkdir(parents=True, exist_ok=True)
            shutil.move(str(src), str(dst))
        except OSError as error:
            raise _error(
                "tool.failed", f"cannot move {src_relative} to {dst_relative}: {error}"
            ) from error
        return {"source": src_relative, "destination": dst_relative, "moved": True}

    def stat(self, path: object) -> dict[str, object]:
        """Return bounded metadata for one workspace path."""
        resolved, relative = self._existing(path)
        self._check("fs.read", relative)
        try:
            metadata = resolved.stat()
        except OSError as error:
            raise _error("tool.failed", f"cannot stat {relative}: {error}") from error
        kind = "directory" if resolved.is_dir() else "file"
        modified = metadata.st_mtime_ns // 1_000_000
        return {
            "path": relative,
            "kind": kind,
            "bytes": metadata.st_size,
            "readonly": not os.access(resolved, os.W_OK),
            "modified_ms": modified,
        }
