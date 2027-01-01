#!/usr/bin/env python3
"""Harness-level Linux 6.12 benchmark: live replen run with knowledge, naive_db and naive_grep."""

from __future__ import annotations

import argparse
import concurrent.futures
import hashlib
import json
import math
import os
import re
import shutil
import sqlite3
import subprocess
import sys
import time
import tomllib
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parents[2]
MAIN_ROOT = Path(
    os.environ.get("REPLEN_MAIN_ROOT", Path.home() / "workspace/replen/replen-daemon")
)
BIN = MAIN_ROOT / "target" / "debug" / "replen"
PYTHON_PATH = ROOT / "python"
MODEL = "deepseek-v4.1-flash"
PROVIDER = "opencode"
EFFORT: str | None = None  # provider default unless --effort overrides it
CELL_TIMEOUT_MS: int | None = None
TURNS = 30
TIMEOUT_S = 420
WORKSPACE = Path("/tmp/opencode/linux-kernel-bench")
RUNS_ROOT = Path("/tmp/opencode/knowledge-harness-runs")
BUNDLES_ROOT = Path("/tmp/opencode/knowledge-harness-bundles")
TASKS_PATH = Path(__file__).resolve().with_name("tasks_harness.json")
REPORTS = ROOT / "bench" / "reports"

OPENCODE_DB = Path(
    os.environ.get("OPENCODE_DB", Path.home() / ".local/share/opencode/opencode.db")
)
OPENCODE_PROXY_URL = ""


def opencode_credential() -> str:
    """Read the active OpenCode OAuth access token from the running app DB."""
    conn = sqlite3.connect(f"file:{OPENCODE_DB}?mode=ro", uri=True, timeout=5)
    try:
        row = conn.execute(
            "SELECT value FROM credential WHERE integration_id = 'opencode' AND active = 1 "
            "ORDER BY time_updated DESC LIMIT 1"
        ).fetchone()
    finally:
        conn.close()
    if row is None:
        raise RuntimeError("no active OpenCode credential found in opencode.db")
    value = json.loads(str(row[0]))
    token = str(value.get("access", ""))
    if not token:
        raise RuntimeError("OpenCode credential has no access token")
    expires = value.get("expires")
    if isinstance(expires, (int, float)) and expires < time.time() * 1000:
        raise RuntimeError(
            "OpenCode OAuth access token is expired; refresh OpenCode authentication"
        )
    return token


ARM_HINTS = {
    "knowledge": (
        "Search tool: replen.knowledge is bound in the cell namespace. "
        "Call replen.knowledge.search(aspects=[...]) for lookup and search(report=<report text>) first for bug/crash "
        "reports; return the result as the cell's last expression. Do not use ai.knowledge or ai.search. "
        "Default results are compact (target path/range/signature/name, match.kind, closeness, confidence, "
        "suggested_action, answers, guidance); detail=True adds metadata. For caller questions use "
        "search(aspects=['Which functions directly call <symbol>?']) once. For a known list of exact names use "
        "resolve_many(symbols=[...]) once; add node(target_id=...) only when graph context is still needed."
    ),
    "naive_db": (
        "Search tool: replen.naive_db is bound in the cell namespace. "
        "Use replen.naive_db.search(queries=['symbol or query'], limit=5) and return the result as the cell's "
        "last expression. Do not use ai.knowledge or ai.search; they are separate unbuilt indexes. "
        "Each result gives a 40-line source window with path, line, end_line and snippet."
    ),
    "naive_grep": (
        "Search tool: no index tool. Use only Python capabilities: ai.search.grep(pattern=..., path='.') "
        "and replen.fs.read(path=..., offset=..., limit=...) for line ranges. Shell/bash is not available. "
        "Do not use ai.knowledge or ai.search.grep is the allowed text-search capability."
    ),
}

COMMON_RULES = (
    "Harness cell rules:\n"
    "- Return a dict/list/string as the cell's last expression. Never call print(). Never call show() on a dict or list.\n"
    "- replen.fs.read(path, offset=0, limit=2000) uses LINE offsets and LINE limits and returns the text slice. "
    "Search pointers and snippets use 1-based LINE numbers, so pass the returned line range directly. "
    "A target may also carry byte_range and signature; for retrieval/location questions, an exact pointer plus signature is enough to answer, so do not read the file body just to confirm it.\n"
    "- For behavior/explanation questions, read only the returned range once instead of dumping whole files.\n"
    "- Shell execution (bash, sh, ai.proc.bash) is forbidden; use direct-argv ai.proc.run(argv=[...]) only for a single process, or the canonical Python capabilities.\n"
    "- Do not call ai.capability.list/describe unless a tool has actually errored; the bound tool docstrings are enough.\n"
    "- Only inspect paths inside the current workspace; do not read /usr/src, /lib/modules or other host paths.\n"
    "- Work efficiently: when an exact hit answers the question, stop searching and answer; after at most 12 cells of exploration, "
    "give your best-supported answer block. Never end a run with only analysis text and no answer block; a concrete best-effort answer is required.\n"
)

KNOWLEDGE_RULES = (
    "- Bug/crash localization: first call replen.knowledge.search(report=<the bug/crash report text>, limit=5). "
    "It strips environment noise and prefers mentioned source paths; inspect only the top 2-3 results, then answer. "
    "Do not guess symbol bags or read full source bodies. \n"
    "- Callers: one replen.knowledge.search(aspects=['Which functions directly call <symbol>?']) returns all high-answer "
    "callers with answers/guidance; if answers are present, emit the answer block and do not call node or any search. \n"
    "- Exact lookup/call-chain: resolve_many(symbols=[...]) once, then answer immediately from the pointer; never verify "
    "with grep. result answers/guidance names the exact symbol|path to emit. \n"
    "- Never call print() or ai.knowledge/ai.search. Never end with analysis text and no answer block; at most 8 cells "
    "of exploration, then emit the best-supported fenced answer block.\n"
)

KNOWLEDGE_FINAL_REMINDER = (
    "\n\nFINAL REMINDER: If answers/suggested_action=answer is returned, your next message must be ONLY the fenced "
    "answer block with zero tool calls, using the symbol|path lines in guidance; do not read files or search again. "
    "If suggested_action=inspect_top, inspect the top 2-3 pointers once and answer; if abstain/refine_query, reformulate "
    "once or report abstention. Never exceed 8 cells."
)


def task_prompt(task: dict[str, Any], arm: str) -> str:
    rules = COMMON_RULES + (KNOWLEDGE_RULES if arm == "knowledge" else "")
    reminder = KNOWLEDGE_FINAL_REMINDER if arm == "knowledge" else ""
    return ARM_HINTS[arm] + "\n\n" + rules + "\n" + task["prompt"] + reminder


def ensure_workspace() -> dict[str, Any]:
    sys.path.insert(0, str(ROOT / "bench" / "knowledge"))
    from prepare_kernel_workspace import DEFAULT_SOURCE, prepare

    prepare(DEFAULT_SOURCE, WORKSPACE)
    config = WORKSPACE / ".replen" / "workspace.toml"
    config.parent.mkdir(parents=True, exist_ok=True)
    if PROVIDER == "opencode":
        base_url = OPENCODE_PROXY_URL
        provider_kind = "local"
    else:
        base_url = "https://api.refuseless.com/v1"
        provider_kind = "openai"
    config.write_text(
        f'''version = "1.0"

[workspace]
name = "linux-kernel-bench"

[providers.catalog.{PROVIDER}]
kind = "{provider_kind}"
base_url = "{base_url}"
default_model = "{MODEL}"

[routing]
approved = ["{PROVIDER}"]

[routing.roles]
implementation = ["{MODEL}"]

[routing.models."{MODEL}"]
provider = "{PROVIDER}"
model = "{MODEL}"
context = 128000
cost = "low"
languages = ["c", "rust", "python", "shell", "toml", "markdown"]
vision = false
max_size = 4
''',
        encoding="utf-8",
    )
    os.environ["REPLEN_WORKSPACE_ROOT"] = str(WORKSPACE)
    index_dir = WORKSPACE / ".replen" / "knowledge"
    naive_db = WORKSPACE / ".replen" / "bench" / "naive.sqlite"
    knowledge_ready = (index_dir / "index.sqlite").exists()
    naive_ready = naive_db.exists()
    if not knowledge_ready or not naive_ready:
        os.chdir(WORKSPACE)
        sys.path.insert(0, str(ROOT / "extensions" / "repl-tools" / "knowledge"))
        import knowledge as K  # noqa: E402
        import run_benchmark as R  # noqa: E402

        if not knowledge_ready:
            t0 = time.time()
            K.refresh()
            print(f"built knowledge index in {time.time() - t0:.1f}s", flush=True)
        if not naive_ready:
            t0 = time.time()
            corpus = R.load_corpus(WORKSPACE)
            R.build_naive_db(WORKSPACE, corpus)
            print(f"built naive db in {time.time() - t0:.1f}s", flush=True)
        os.chdir(ROOT)
    return {
        "workspace": str(WORKSPACE),
        "knowledge_index": str(index_dir / "index.sqlite"),
        "naive_db": str(naive_db),
    }


def prepare_arm_workspaces(arms: list[str]) -> dict[str, Path]:
    """Create one isolated workspace per arm: hardlinked kernel source and arm-specific index/tool."""
    base = BUNDLES_ROOT / "workspaces"
    if base.exists():
        shutil.rmtree(base)
    base.mkdir(parents=True)
    empty_bundle = BUNDLES_ROOT / "empty"
    empty_bundle.mkdir(parents=True, exist_ok=True)
    paths: dict[str, Path] = {}
    for arm in arms:
        root = base / arm
        root.mkdir(parents=True)
        # Hardlink the read-only kernel tree; omit that source's .replen directory.
        for entry in WORKSPACE.iterdir():
            if entry.name == ".replen":
                continue
            dest = root / entry.name
            if entry.is_dir():
                subprocess.run(
                    ["cp", "-a", "--reflink=auto", str(entry), str(dest)], check=True
                )
            else:
                shutil.copy2(entry, dest)
        replen = root / ".replen"
        (replen / "knowledge").mkdir(parents=True)
        (replen / "bench").mkdir(parents=True)
        (replen / "repl-tools").mkdir(parents=True)
        shutil.copy2(
            WORKSPACE / ".replen" / "workspace.toml", replen / "workspace.toml"
        )
        if arm == "knowledge":
            shutil.copy2(
                WORKSPACE / ".replen" / "knowledge" / "config.toml",
                replen / "knowledge" / "config.toml",
            )
            shutil.copy2(
                WORKSPACE / ".replen" / "knowledge" / "index.sqlite",
                replen / "knowledge" / "index.sqlite",
            )
            shutil.copytree(
                ROOT / "extensions" / "repl-tools" / "knowledge",
                replen / "repl-tools" / "knowledge",
                ignore=shutil.ignore_patterns("__pycache__"),
            )
        elif arm == "naive_db":
            shutil.copy2(
                WORKSPACE / ".replen" / "bench" / "naive.sqlite",
                replen / "bench" / "naive.sqlite",
            )
            shutil.copytree(
                ROOT / "bench" / "harness" / "naive_db_tool",
                replen / "repl-tools" / "naive-db",
                ignore=shutil.ignore_patterns("__pycache__"),
            )
        paths[arm] = root
    paths["__empty_bundle__"] = empty_bundle
    return paths


def parse_http(session_dir: Path) -> tuple[list[dict[str, Any]], str]:
    http_dir = session_dir / "http"
    responses: list[dict[str, Any]] = []
    final_text = ""
    if not http_dir.is_dir():
        return responses, final_text
    bodies: list[Path] = []
    for sub in sorted(http_dir.iterdir()):
        if sub.is_dir():
            bodies.extend(p for p in sub.glob("body-*.bin") if p.is_file())

    def num(path: Path) -> int:
        m = re.search(r"body-(\d+)\.bin$", path.name)
        return int(m.group(1)) if m else 0

    for path in sorted(bodies, key=num):
        text = path.read_text(encoding="utf-8", errors="ignore")
        calls: dict[int, dict[str, str]] = {}
        content = ""
        for line in text.splitlines():
            if not line.startswith("data: "):
                continue
            try:
                data = json.loads(line[6:])
            except json.JSONDecodeError:
                continue
            for choice in data.get("choices", []):
                delta = choice.get("delta", {})
                if delta.get("content"):
                    content += str(delta["content"])
                for tc in delta.get("tool_calls") or []:
                    idx = int(tc.get("index", 0))
                    fn = tc.get("function", {})
                    slot = calls.setdefault(idx, {"name": "", "arguments": ""})
                    if fn.get("name"):
                        slot["name"] += str(fn["name"])
                    if fn.get("arguments"):
                        slot["arguments"] += str(fn["arguments"])
        parsed_calls = []
        for idx in sorted(calls):
            slot = calls[idx]
            code = ""
            try:
                args = json.loads(slot["arguments"])
                code = str(args.get("code", ""))
            except json.JSONDecodeError:
                code = ""
            parsed_calls.append({"name": slot["name"], "code": code})
        responses.append({"body": path.name, "calls": parsed_calls, "content": content})
        if content.strip():
            final_text = content
    return responses, final_text


def count_code_calls(responses: list[dict[str, Any]]) -> dict[str, int]:
    counts = {"tools": 0, "ai": 0, "bash": 0, "retrieval": 0}
    details: dict[str, int] = {}
    for response in responses:
        for call in response["calls"]:
            code = call.get("code", "")
            for ns, name in re.findall(
                r"(?:tools|replen)\.([A-Za-z_]\w*)\.([A-Za-z_]\w*)\s*\(", code
            ):
                key = f"replen.{ns}.{name}"
                details[key] = details.get(key, 0) + 1
                counts["tools"] += 1
                if ns in {"knowledge", "naive_db"}:
                    counts["retrieval"] += 1
            for ns, name in re.findall(
                r"ai\.([A-Za-z_]\w*)\.([A-Za-z_]\w*)\s*\(", code
            ):
                key = f"ai.{ns}.{name}"
                details[key] = details.get(key, 0) + 1
                counts["ai"] += 1
            bash_count = len(re.findall(r"\bbash\s*\(", code))
            if bash_count:
                details["bash"] = details.get("bash", 0) + bash_count
                counts["bash"] += bash_count
    counts["details"] = details  # type: ignore[assignment]
    return counts


BLOCK_RE = re.compile(r"```([A-Za-z0-9_-]*)\s*\n(.*?)```", re.DOTALL)


def fences(text: str) -> list[tuple[str, str]]:
    return [(m.group(1).lower(), m.group(2)) for m in BLOCK_RE.finditer(text or "")]


def norm_name(name: str) -> str:
    value = str(name).strip().strip("`").strip()
    value = re.sub(
        r"^(?:struct|enum|union|class|function|fn|macro|global variable|variable)\s+",
        "",
        value,
        flags=re.IGNORECASE,
    )
    value = re.sub(r"\(\)$", "", value)
    return value.casefold()


def norm_path(path: str) -> str:
    value = str(path).strip().strip("`").strip()
    value = value.replace("\\", "/")
    for prefix in ("./", "/workspace/", "/tmp/opencode/linux-kernel-bench/"):
        if value.startswith(prefix):
            value = value[len(prefix) :]
    return value.casefold()


def parse_pairs_from(lines: str) -> list[tuple[str, str]]:
    out = []
    for raw in lines.splitlines():
        line = raw.strip().strip("`").strip()
        if not line or line.startswith("#") or "|" not in line:
            continue
        if line.count("|") != 1:
            continue
        name, path = line.split("|", 1)
        name = name.strip().strip("`").strip()
        path = path.strip().strip("`").strip()
        if path.lower().startswith(("repo/relative/path", "<", "path")):
            continue
        if not path or " " in path:
            path = path.split()[0]
        if name or path:
            out.append((name, norm_path(path)))
    return out


def extract_pairs(text: str, labels: tuple[str, ...]) -> list[tuple[str, str]]:
    chunks = [body for label, body in fences(text) if label in labels]
    if not chunks:
        chunks = [text]
    out = []
    for chunk in chunks:
        out.extend(parse_pairs_from(chunk))
    return out


def extract_chain(text: str) -> list[tuple[str, str, int | None]]:
    chunks = [body for label, body in fences(text) if label == "answer"]
    if not chunks:
        chunks = [text]
    out = []
    for chunk in chunks:
        for raw in chunk.splitlines():
            line = raw.strip().strip("`").strip()
            if not line or line.count("|") != 2:
                continue
            name, path, line_no = [
                part.strip().strip("`") for part in line.split("|", 2)
            ]
            try:
                number = (
                    int(re.search(r"\d+", line_no).group(0))
                    if re.search(r"\d+", line_no)
                    else None
                )
            except (ValueError, AttributeError):
                number = None
            if name and path:
                out.append((name, norm_path(path), number))
    return out


def extract_diff(text: str) -> str:
    diffs = [body for label, body in fences(text) if label in {"diff", "patch"}]
    if diffs:
        return "\n".join(diffs)
    lines = [
        line
        for line in (text or "").splitlines()
        if line.startswith(("diff --git ", "--- ", "+++ "))
    ]
    return "\n".join(lines)


def diff_files(diff: str) -> set[str]:
    files: set[str] = set()
    for line in diff.splitlines():
        m = re.match(r"\+\+\+ [ab]/(\S+)", line)
        if m and m.group(1) != "/dev/null":
            files.add(norm_path(m.group(1)))
        m = re.match(r"--- [ab]/(\S+)", line)
        if m and m.group(1) != "/dev/null":
            files.add(norm_path(m.group(1)))
        m = re.match(r"diff --git a/(\S+) b/(\S+)", line)
        if m:
            files.add(norm_path(m.group(1)))
            files.add(norm_path(m.group(2)))
    return files


def score_task(task: dict[str, Any], answer: str) -> dict[str, Any]:
    expected = task["expected"]
    kind = expected["type"]
    if kind == "set":
        exp = {
            (norm_name(str(name)), norm_path(path)) for name, path in expected["items"]
        }
        pred = {
            (norm_name(name), path)
            for name, path in extract_pairs(answer, ("answer", "kbench"))
        }
        matched = exp & pred
        recall = len(matched) / len(exp) if exp else 0.0
        precision = len(matched) / len(pred) if pred else 0.0
        f1 = (
            2 * precision * recall / (precision + recall) if precision + recall else 0.0
        )
        success = f1 >= float(expected.get("min_f1", 0.99))
        return {
            "success": success,
            "recall": round(recall, 4),
            "precision": round(precision, 4),
            "f1": round(f1, 4),
            "step_successes": len(matched),
            "step_total": len(exp),
            "predicted": [[name, path] for name, path in sorted(pred)],
            "expected": [[name, path] for name, path in sorted(exp)],
        }
    if kind == "chain":
        exp_items = expected["items"]
        pred = extract_chain(answer)
        matched = 0
        details = []
        for idx, item in enumerate(exp_items):
            ok = False
            if idx < len(pred):
                name, path, line = pred[idx]
                line_ok = line is not None and abs(line - int(item["line"])) <= int(
                    item.get("line_tolerance", 2)
                )
                ok = (
                    name.casefold() == str(item["name"]).casefold()
                    and path == norm_path(item["path"])
                    and line_ok
                )
            details.append(
                {
                    "index": idx,
                    "expected": item["name"],
                    "predicted": pred[idx] if idx < len(pred) else None,
                    "ok": ok,
                }
            )
            if ok:
                matched += 1
        success = matched == len(exp_items) and len(pred) == len(exp_items)
        return {
            "success": success,
            "recall": round(matched / max(len(exp_items), 1), 4),
            "precision": round(matched / max(len(pred), 1), 4) if pred else 0.0,
            "f1": round(matched / max(len(exp_items), len(pred), 1), 4),
            "step_successes": matched,
            "step_total": len(exp_items),
            "predicted": [[name, path, line] for name, path, line in pred],
            "details": details,
        }
    if kind == "patch":
        exp = {
            (norm_name(str(name)), norm_path(path)) for name, path in expected["items"]
        }
        pred = {
            (norm_name(name), path)
            for name, path in extract_pairs(answer, ("kbench", "answer"))
        }
        matched = exp & pred
        recall = len(matched) / len(exp) if exp else 0.0
        precision = len(matched) / len(pred) if pred else 0.0
        f1 = (
            2 * precision * recall / (precision + recall) if precision + recall else 0.0
        )
        diff = extract_diff(answer)
        touched = diff_files(diff)
        expected_files = {norm_path(path) for path in expected.get("files", [])}
        touches = bool(expected_files & touched)
        diff_ok = len(diff.strip()) >= 20 and any(
            line.startswith(("+++", "---", "diff --git")) for line in diff.splitlines()
        )
        success = f1 >= float(expected.get("min_f1", 0.8)) and touches and diff_ok
        return {
            "success": success,
            "recall": round(recall, 4),
            "precision": round(precision, 4),
            "f1": round(f1, 4),
            "diff_present": bool(diff.strip()),
            "diff_ok": diff_ok,
            "diff_touches_expected": touches,
            "diff_files": sorted(touched),
            "step_successes": 1 if success else 0,
            "step_total": 1,
            "predicted": [[name, path] for name, path in sorted(pred)],
            "expected": [[name, path] for name, path in sorted(exp)],
        }
    raise ValueError(f"unknown expected type {kind}")


def parse_http_usage(session_dir: Path) -> dict[str, Any] | None:
    """Recover per-call usage from provider SSE bodies when stdout is absent (timeouts)."""
    http_dir = session_dir / "http"
    if not http_dir.is_dir():
        return None
    bodies: list[Path] = []
    for sub in sorted(http_dir.iterdir()):
        if sub.is_dir():
            bodies.extend(p for p in sub.glob("body-*.bin") if p.is_file())
    totals = {
        "input": 0,
        "output": 0,
        "reasoning": 0,
        "cache_read": 0,
        "cache_write": 0,
        "calls": 0,
    }
    for path in bodies:
        last_usage: dict[str, Any] | None = None
        for line in path.read_text(encoding="utf-8", errors="ignore").splitlines():
            if not line.startswith("data: "):
                continue
            try:
                data = json.loads(line[6:])
            except json.JSONDecodeError:
                continue
            usage = data.get("usage")
            if isinstance(usage, dict):
                last_usage = usage
        if not last_usage:
            continue
        opencode_tokens = (last_usage.get("opencode") or {}).get("tokens") or {}
        if not isinstance(opencode_tokens, dict):
            opencode_tokens = {}
        details = last_usage.get("prompt_tokens_details") or {}
        if not isinstance(details, dict):
            details = {}
        input_total = int(last_usage.get("prompt_tokens", 0) or 0)
        output_total = int(last_usage.get("completion_tokens", 0) or 0)
        cache_read = int(
            opencode_tokens.get("cache_read", details.get("cached_tokens", 0)) or 0
        )
        cache_write = int(opencode_tokens.get("cache_write_5m", 0) or 0) + int(
            opencode_tokens.get("cache_write_1h", 0) or 0
        )
        reasoning = int(
            opencode_tokens.get(
                "reasoning",
                (last_usage.get("completion_tokens_details") or {}).get(
                    "reasoning_tokens", 0
                ),
            )
            or 0
        )
        if not input_total and opencode_tokens.get("input") is not None:
            input_total = int(opencode_tokens.get("input", 0) or 0) + cache_read
        if not output_total and opencode_tokens.get("output") is not None:
            output_total = int(opencode_tokens.get("output", 0) or 0)
        totals["input"] += input_total
        totals["output"] += output_total
        totals["reasoning"] += reasoning
        totals["cache_read"] += cache_read
        totals["cache_write"] += cache_write
        totals["calls"] += 1
    if totals["calls"] == 0:
        return None
    fresh = max(0, totals["input"] - totals["cache_read"] - totals["cache_write"])
    totals["weighted"] = (
        fresh * 4
        + totals["cache_read"]
        + totals["cache_write"] * 2
        + totals["output"] * 12
    )
    return totals


def _read_stdout_metrics(stdout: str) -> dict[str, Any]:
    out: dict[str, Any] = {}
    patterns = {
        "stop": r"^stop\s+(\S+)",
        "turns": r"^turns\s+(\d+)",
        "spent_weighted": r"^spent\s+(\d+) weighted tokens",
        "cells": r"^cells\s+(\d+)",
        "calls_ok": r"^calls\s+(\d+) ok, (\d+) failed",
    }
    for key, pattern in patterns.items():
        m = re.search(pattern, stdout, re.MULTILINE)
        if m:
            if key == "calls_ok":
                out[key] = [int(m.group(1)), int(m.group(2))]
            elif key == "stop":
                out[key] = m.group(1)
            else:
                out[key] = int(m.group(1))
    m = re.search(
        r"^tokens\s+input\s+(\d+) output\s+(\d+) reasoning\s+(\d+) cache_read\s+(\d+)",
        stdout,
        re.MULTILINE,
    )
    if m:
        (
            out["input_tokens"],
            out["output_tokens"],
            out["reasoning_tokens"],
            out["cache_read_tokens"],
        ) = [int(x) for x in m.groups()]
    return out


def _classify_cell_error(summary: str) -> tuple[str, str]:
    low = summary.lower()
    if "repltoolerror" in low or "repl_toole" in low:
        binding = ""
        m = re.search(r"(tools\.[A-Za-z_]\w*\.[A-Za-z_]\w+)", summary)
        if m:
            binding = m.group(1)
        return "repl_tool", binding
    if "policyerror" in low or "permission.denied" in low:
        return "policy", ""
    if (
        "capabilityerror" in low
        or "tool.invalid_argument" in low
        or "path.invalid" in low
        or "refused" in low
    ):
        return "capability", ""
    if any(
        name in summary
        for name in (
            "SyntaxError",
            "NameError",
            "TypeError",
            "AttributeError",
            "ImportError",
            "ValueError",
            "KeyError",
            "IndexError",
        )
    ):
        return "cell_python", ""
    if "timed out" in low or "timeout" in low:
        return "timeout", ""
    return "other", ""


def _classify_inner_error(detail: str) -> str:
    low = detail.lower()
    if any(
        word in low
        for word in ("worker exited", "timed out", "malformed json", "worker returned")
    ):
        return "harness_worker"
    if any(
        word in low
        for word in (
            "sqlite",
            "database",
            "not found",
            "no such table",
            "corrupt",
            "locked",
            "operationalerror",
        )
    ):
        return "index_environment"
    if any(
        word in low
        for word in (
            "must",
            "unknown",
            "invalid",
            "expected",
            "takes no",
            "no argument",
            "not a ",
            "requires",
        )
    ):
        return "agent_argument"
    return "tool_error"


def analyze_run(
    run_dir: Path, session_dir: Path, stdout: str, stderr: str, task: dict[str, Any]
) -> dict[str, Any]:
    metrics = _read_stdout_metrics(stdout)
    http_usage = parse_http_usage(session_dir)
    responses, final_answer = parse_http(session_dir)
    if not final_answer.strip():
        said = [
            line[9:] for line in stdout.splitlines() if line.startswith("said     ")
        ]
        final_answer = "\n".join(said)
    (run_dir / "final_answer.txt").write_text(final_answer, encoding="utf-8")
    code_counts = count_code_calls(responses)
    failures: list[dict[str, Any]] = []
    failure_classes: dict[str, int] = {}
    events_path = session_dir / "events.sqlite"
    repl_calls = 0
    repl_failures = 0
    model_calls = 0
    event_usage = {"input_tokens": 0, "output_tokens": 0}
    stop_reason = ""
    if events_path.exists():
        conn = sqlite3.connect(events_path)
        cols = [row[1] for row in conn.execute("PRAGMA table_info(events)")]
        for row in conn.execute("SELECT * FROM events ORDER BY seq"):
            rec = dict(zip(cols, row))
            kind = str(rec.get("kind", ""))
            try:
                payload = json.loads(rec.get("payload") or "{}")
            except json.JSONDecodeError:
                payload = {}
            if kind == "tool_call.started":
                repl_calls += 1
            elif kind == "tool_call.finished":
                if not payload.get("ok", False):
                    repl_failures += 1
                    summary = str(payload.get("summary", "tool call failed"))
                    cls, binding = _classify_cell_error(summary)
                    failure_classes[cls] = failure_classes.get(cls, 0) + 1
                    failures.append(
                        {
                            "layer": "repl_cell",
                            "class": cls,
                            "binding": binding or "repl",
                            "detail": summary,
                        }
                    )
            elif kind == "model_call.finished":
                model_calls += 1
                event_usage["input_tokens"] += int(payload.get("input_tokens", 0) or 0)
                event_usage["output_tokens"] += int(
                    payload.get("output_tokens", 0) or 0
                )
                stop_reason = str(payload.get("stop_reason", stop_reason))
        conn.close()
    lifecycle_path = session_dir / "tools.lifecycle.jsonl"
    lifecycle_completed = 0
    lifecycle_failed = 0
    lifecycle_by_binding: dict[str, dict[str, int]] = {}
    package_events: list[dict[str, Any]] = []
    if lifecycle_path.exists():
        for raw in lifecycle_path.read_text(
            encoding="utf-8", errors="ignore"
        ).splitlines():
            if not raw.strip():
                continue
            try:
                event = json.loads(raw)
            except json.JSONDecodeError:
                continue
            name = str(event.get("event", ""))
            binding = str(event.get("binding", "unknown"))
            if name == "call_completed":
                lifecycle_completed += 1
                slot = lifecycle_by_binding.setdefault(
                    binding, {"completed": 0, "failed": 0}
                )
                slot["completed"] += 1
            elif name == "call_failed":
                lifecycle_failed += 1
                detail = str(event.get("detail", "tool call failed"))
                cls = _classify_inner_error(detail)
                failure_classes[cls] = failure_classes.get(cls, 0) + 1
                failures.append(
                    {
                        "layer": "repl_tool",
                        "class": cls,
                        "binding": binding,
                        "detail": detail,
                    }
                )
                slot = lifecycle_by_binding.setdefault(
                    binding, {"completed": 0, "failed": 0}
                )
                slot["failed"] += 1
            elif name in {"package_refused", "call_started"}:
                package_events.append(event)
                if name == "package_refused":
                    failure_classes["package_load"] = (
                        failure_classes.get("package_load", 0) + 1
                    )
                    failures.append(
                        {
                            "layer": "package",
                            "class": "package_load",
                            "binding": str(event.get("package", "")),
                            "detail": str(event.get("detail", "")),
                        }
                    )
    score = score_task(task, final_answer)
    session_cells = 0
    out_root = session_dir / "out"
    if out_root.is_dir():
        cell_numbers = [
            int(path.name)
            for path in out_root.iterdir()
            if path.is_dir() and path.name.isdigit()
        ]
        session_cells = max(cell_numbers) if cell_numbers else 0
    if metrics.get("spent_weighted"):
        token_source = "stdout"
        token_complete = True
        input_tokens = int(
            metrics.get("input_tokens", event_usage["input_tokens"]) or 0
        )
        output_tokens = int(
            metrics.get("output_tokens", event_usage["output_tokens"]) or 0
        )
        reasoning_tokens = int(metrics.get("reasoning_tokens", 0) or 0)
        cache_read = int(metrics.get("cache_read_tokens", 0) or 0)
        cache_write = int(metrics.get("cache_write_tokens", 0) or 0)
    elif http_usage is not None:
        token_source = "http"
        token_complete = True
        input_tokens = int(http_usage["input"])
        output_tokens = int(http_usage["output"])
        reasoning_tokens = int(http_usage["reasoning"])
        cache_read = int(http_usage["cache_read"])
        cache_write = int(http_usage["cache_write"])
    else:
        input_tokens = int(event_usage["input_tokens"])
        output_tokens = int(event_usage["output_tokens"])
        reasoning_tokens = 0
        cache_read = 0
        cache_write = 0
        token_source = "events_estimate" if input_tokens or output_tokens else "none"
        token_complete = False
    fresh_input = max(0, input_tokens - cache_read - cache_write)
    weighted_input = fresh_input * 4 + cache_read + cache_write * 2
    weighted_output = output_tokens * 12
    weighted_reasoning = reasoning_tokens * 12
    weighted = int(metrics.get("spent_weighted", 0) or 0)
    if not weighted:
        weighted = weighted_input + weighted_output
    result = {
        "success": bool(score["success"]),
        "score": score,
        "tokens": weighted,
        "weighted_tokens": weighted,
        "input_tokens": input_tokens,
        "fresh_input_tokens": fresh_input,
        "cache_read_tokens": cache_read,
        "cache_write_tokens": cache_write,
        "weighted_input_tokens": weighted_input,
        "weighted_output_tokens": weighted_output,
        "weighted_reasoning_tokens": weighted_reasoning,
        "token_usage_source": token_source,
        "token_usage_complete": token_complete,
        "output_tokens": output_tokens,
        "reasoning_tokens": reasoning_tokens,
        "turns": int(
            metrics.get("turns", 0)
            or (int(http_usage["calls"]) if http_usage else 0)
            or model_calls
        ),
        "model_calls": model_calls or (int(http_usage["calls"]) if http_usage else 0),
        "repl_calls": repl_calls or int(metrics.get("cells", 0) or 0) or session_cells,
        "repl_failures": repl_failures,
        "inner_calls": code_counts,
        "inner_tool_calls": lifecycle_completed + lifecycle_failed,
        "inner_tool_completed": lifecycle_completed,
        "inner_tool_failures": lifecycle_failed,
        "inner_tool_by_binding": lifecycle_by_binding,
        "tool_failures": failures,
        "failure_classes": failure_classes,
        "package_events": package_events,
        "stop": metrics.get("stop", stop_reason)
        or ("timeout" if "HARNESS TIMEOUT" in stderr else ""),
        "answer_chars": len(final_answer),
    }
    return result


def run_one(
    task: dict[str, Any],
    arm: str,
    rep: int,
    label: str,
    arm_workspace: Path,
    empty_bundle: Path,
    run_root: Path,
) -> dict[str, Any]:
    safe_task = re.sub(r"[^A-Za-z0-9_.-]", "_", task["id"])
    run_dir = run_root / f"{safe_task}__{arm}__r{rep}"
    if run_dir.exists():
        shutil.rmtree(run_dir)
    run_dir.mkdir(parents=True)
    config_home = run_dir / "config"
    (config_home / "replen").mkdir(parents=True)
    target_credentials = config_home / "replen" / "credentials.toml"
    if PROVIDER == "opencode":
        target_credentials.write_text(
            'opencode = "local-opencode-proxy"\n', encoding="utf-8"
        )
        os.chmod(target_credentials, 0o600)
    else:
        credentials = Path(
            os.environ.get(
                "REPLEN_CREDENTIALS",
                Path.home() / ".replen/credentials.toml",
            )
        )
        if credentials.exists():
            shutil.copy(credentials, target_credentials)
            os.chmod(target_credentials, 0o600)
    session = hashlib.sha1(f"{label}:{task['id']}:{arm}:{rep}".encode()).hexdigest()[
        :12
    ]
    prompt = task_prompt(task, arm)
    manifest = {
        "label": label,
        "task": task["id"],
        "category": task["category"],
        "source": task.get("source"),
        "provenance": task.get("provenance"),
        "arm": arm,
        "replicate": rep,
        "model": MODEL,
        "provider": PROVIDER,
        "effort": EFFORT,
        "turns": TURNS,
        "cell_timeout_ms": CELL_TIMEOUT_MS,
        "session": session,
        "workspace": str(arm_workspace),
        "bundle_root": str(empty_bundle),
        "prompt": prompt,
        "expected": task["expected"],
    }
    (run_dir / "manifest.json").write_text(
        json.dumps(manifest, indent=2) + "\n", encoding="utf-8"
    )
    cmd = [
        str(BIN),
        "run",
        prompt,
        "--root",
        str(arm_workspace),
        "--provider",
        PROVIDER,
        "--model",
        MODEL,
        "--turns",
        str(TURNS),
        "--session",
        session,
    ]
    if EFFORT:
        cmd += ["--effort", EFFORT]
    if CELL_TIMEOUT_MS:
        cmd += ["--cell-timeout", str(CELL_TIMEOUT_MS)]
    env = dict(os.environ)
    env["REPLEN_WORKSPACE_ROOT"] = str(arm_workspace)
    env["REPLEN_PYTHON_PATH"] = str(PYTHON_PATH)
    env["REPLEN_BUNDLED_TOOLS"] = str(empty_bundle)
    env["XDG_CONFIG_HOME"] = str(config_home)
    for manifest_path in sorted(
        (arm_workspace / ".replen" / "repl-tools").glob("*/tool.toml")
    ):
        try:
            parsed = tomllib.loads(manifest_path.read_text(encoding="utf-8"))
            package_name = parsed["package"]["name"]
        except Exception:
            continue
        rel = manifest_path.relative_to(arm_workspace).as_posix()
        artifact = f"repl-tool:{package_name}@{rel}"
        subprocess.run(
            [str(BIN), "trust", "accept", artifact, "--root", str(arm_workspace)],
            cwd=ROOT,
            env=env,
            capture_output=True,
            text=True,
            timeout=30,
        )
    pre_session = arm_workspace / ".replen" / "sessions" / session
    if pre_session.exists():
        shutil.rmtree(pre_session)
    started = time.time()
    timed_out = False
    try:
        proc = subprocess.run(
            cmd, cwd=ROOT, env=env, capture_output=True, text=True, timeout=TIMEOUT_S
        )
        stdout, stderr, code = proc.stdout, proc.stderr, proc.returncode
    except subprocess.TimeoutExpired as error:
        timed_out = True
        stdout = (
            (error.stdout or b"").decode()
            if isinstance(error.stdout, bytes)
            else (error.stdout or "")
        )
        stderr = (
            (error.stderr or b"").decode()
            if isinstance(error.stderr, bytes)
            else (error.stderr or "")
        )
        stderr += "\nHARNESS TIMEOUT\n"
        code = -1
    elapsed = round(time.time() - started, 2)
    (run_dir / "stdout.txt").write_text(stdout, encoding="utf-8")
    (run_dir / "stderr.txt").write_text(stderr, encoding="utf-8")
    source_session = arm_workspace / ".replen" / "sessions" / session
    session_copy = run_dir / "session"
    if source_session.exists():
        shutil.copytree(source_session, session_copy, dirs_exist_ok=True)
    infra_failure = None
    if timed_out:
        infra_failure = {"class": "timeout", "detail": f"exceeded {TIMEOUT_S}s timeout"}
    elif (
        "provider failed" in stderr
        or "provider refused" in stderr
        or "Balance too low" in stderr
    ):
        infra_failure = {"class": "provider", "detail": stderr.strip()[-500:]}
    elif code == 2 and not (session_copy / "events.sqlite").exists():
        infra_failure = {"class": "run_start", "detail": stderr.strip()[-500:]}
    try:
        metrics = analyze_run(run_dir, session_copy, stdout, stderr, task)
        metrics["infra_failure"] = infra_failure
        if infra_failure is not None:
            metrics["success"] = False
            metrics.setdefault("score", {})["success"] = False
    except Exception as error:  # noqa: BLE001
        metrics = {
            "success": False,
            "error": f"{type(error).__name__}: {error}",
            "tokens": 0,
            "repl_calls": 0,
            "repl_failures": 0,
            "inner_calls": {
                "tools": 0,
                "ai": 0,
                "bash": 0,
                "retrieval": 0,
                "details": {},
            },
            "inner_tool_calls": 0,
            "inner_tool_failures": 0,
            "tool_failures": [],
            "failure_classes": {"analysis": 1},
            "infra_failure": infra_failure
            or {"class": "analysis", "detail": f"{type(error).__name__}: {error}"},
            "score": {"success": False, "step_successes": 0, "step_total": 1},
        }
    row = {
        "label": label,
        "arm": arm,
        "task": task["id"],
        "category": task["category"],
        "replicate": rep,
        "exit_code": code,
        "elapsed_s": elapsed,
        "timed_out": timed_out,
        "run_dir": str(run_dir),
        "metrics": metrics,
    }
    (run_dir / "result.json").write_text(
        json.dumps(row, indent=2) + "\n", encoding="utf-8"
    )
    return row


def _sum(values: list[float]) -> float:
    return float(sum(values))


def aggregate_rows(rows: list[dict[str, Any]], arms: list[str]) -> dict[str, Any]:
    arms_agg: dict[str, Any] = {}
    for arm in arms:
        all_arm_rows = [row for row in rows if row["arm"] == arm]
        if not all_arm_rows:
            continue
        arm_rows = [
            row for row in all_arm_rows if not row["metrics"].get("infra_failure")
        ]
        infra_rows = [
            row for row in all_arm_rows if row["metrics"].get("infra_failure")
        ]
        if not arm_rows:
            continue
        successes = [row for row in arm_rows if row["metrics"].get("success")]
        step_successes = sum(
            int(row["metrics"].get("score", {}).get("step_successes", 0))
            for row in arm_rows
        )
        step_total = sum(
            int(row["metrics"].get("score", {}).get("step_total", 0))
            for row in arm_rows
        )
        tokens = sum(int(row["metrics"].get("tokens", 0)) for row in arm_rows)
        success_tokens = sum(int(row["metrics"].get("tokens", 0)) for row in successes)
        repl_calls = sum(int(row["metrics"].get("repl_calls", 0)) for row in arm_rows)
        success_calls = sum(
            int(row["metrics"].get("repl_calls", 0)) for row in successes
        )
        inner = sum(
            int(row["metrics"].get("inner_calls", {}).get("tools", 0))
            + int(row["metrics"].get("inner_calls", {}).get("ai", 0))
            + int(row["metrics"].get("inner_calls", {}).get("bash", 0))
            for row in arm_rows
        )
        retrieval = sum(
            int(row["metrics"].get("inner_calls", {}).get("retrieval", 0))
            for row in arm_rows
        )
        repl_failures = sum(
            int(row["metrics"].get("repl_failures", 0)) for row in arm_rows
        )
        inner_calls_total = sum(
            int(row["metrics"].get("inner_tool_calls", 0)) for row in arm_rows
        )
        inner_failures = sum(
            int(row["metrics"].get("inner_tool_failures", 0)) for row in arm_rows
        )
        failure_classes: dict[str, int] = {}
        for row in arm_rows:
            for cls, count in (row["metrics"].get("failure_classes") or {}).items():
                failure_classes[cls] = failure_classes.get(cls, 0) + int(count)
        tasks_with_failure = sum(
            1 for row in arm_rows if row["metrics"].get("tool_failures")
        )
        tasks_with_repl_failure = sum(
            1 for row in arm_rows if int(row["metrics"].get("repl_failures", 0)) > 0
        )
        tasks_with_inner_failure = sum(
            1
            for row in arm_rows
            if int(row["metrics"].get("inner_tool_failures", 0)) > 0
        )
        fresh_total = 0
        weighted_input_total = 0
        weighted_output_total = 0
        weighted_reasoning_total = 0
        for row in arm_rows:
            m = row["metrics"]
            cache_read = int(m.get("cache_read_tokens", 0) or 0)
            cache_write = int(m.get("cache_write_tokens", 0) or 0)
            input_tokens = int(m.get("input_tokens", 0) or 0)
            output_tokens = int(m.get("output_tokens", 0) or 0)
            reasoning_tokens = int(m.get("reasoning_tokens", 0) or 0)
            fresh = int(
                m.get(
                    "fresh_input_tokens",
                    max(0, input_tokens - cache_read - cache_write),
                )
                or 0
            )
            fresh_total += fresh
            weighted_input_total += int(
                m.get("weighted_input_tokens", fresh * 4 + cache_read + cache_write * 2)
                or 0
            )
            weighted_output_total += int(
                m.get("weighted_output_tokens", output_tokens * 12) or 0
            )
            weighted_reasoning_total += int(
                m.get("weighted_reasoning_tokens", reasoning_tokens * 12) or 0
            )
        success_with_failure = sum(
            1 for row in successes if row["metrics"].get("tool_failures")
        )
        weighted = tokens
        arms_agg[arm] = {
            "tasks": len(arm_rows),
            "attempted": len(all_arm_rows),
            "infra_failed": len(infra_rows),
            "infra_failure_classes": {
                cls: sum(
                    1
                    for r in infra_rows
                    if r["metrics"].get("infra_failure", {}).get("class") == cls
                )
                for cls in sorted(
                    {
                        r["metrics"].get("infra_failure", {}).get("class", "unknown")
                        for r in infra_rows
                    }
                )
            },
            "successes": len(successes),
            "success_rate": round(len(successes) / len(arm_rows), 4),
            "step_successes": step_successes,
            "step_total": step_total,
            "step_success_rate": round(step_successes / step_total, 4)
            if step_total
            else 0.0,
            "total_tokens": tokens,
            "mean_tokens": round(tokens / len(arm_rows), 2),
            "tokens_per_success": round(tokens / len(successes), 2)
            if successes
            else None,
            "mean_tokens_on_success": round(success_tokens / len(successes), 2)
            if successes
            else None,
            "total_repl_calls": repl_calls,
            "mean_repl_calls": round(repl_calls / len(arm_rows), 2),
            "repl_calls_per_success": round(repl_calls / len(successes), 2)
            if successes
            else None,
            "mean_calls": round(repl_calls / len(arm_rows), 2),
            "calls_per_success": round(repl_calls / len(successes), 2)
            if successes
            else None,
            "total_inner_calls": inner,
            "mean_inner_calls": round(inner / len(arm_rows), 2),
            "total_retrieval_calls": retrieval,
            "mean_retrieval_calls": round(retrieval / len(arm_rows), 2),
            "mean_turns": round(
                sum(int(row["metrics"].get("turns", 0)) for row in arm_rows)
                / len(arm_rows),
                2,
            ),
            "mean_model_calls": round(
                sum(int(row["metrics"].get("model_calls", 0)) for row in arm_rows)
                / len(arm_rows),
                2,
            ),
            "mean_input_tokens": round(
                sum(int(row["metrics"].get("input_tokens", 0)) for row in arm_rows)
                / len(arm_rows),
                2,
            ),
            "mean_output_tokens": round(
                sum(int(row["metrics"].get("output_tokens", 0)) for row in arm_rows)
                / len(arm_rows),
                2,
            ),
            "mean_reasoning_tokens": round(
                sum(int(row["metrics"].get("reasoning_tokens", 0)) for row in arm_rows)
                / len(arm_rows),
                2,
            ),
            "mean_cache_read_tokens": round(
                sum(int(row["metrics"].get("cache_read_tokens", 0)) for row in arm_rows)
                / len(arm_rows),
                2,
            ),
            "mean_cache_write_tokens": round(
                sum(
                    int(row["metrics"].get("cache_write_tokens", 0)) for row in arm_rows
                )
                / len(arm_rows),
                2,
            ),
            "mean_fresh_input_tokens": round(fresh_total / len(arm_rows), 2),
            "mean_weighted_input_tokens": round(
                weighted_input_total / len(arm_rows), 2
            ),
            "mean_weighted_output_tokens": round(
                weighted_output_total / len(arm_rows), 2
            ),
            "mean_weighted_reasoning_tokens": round(
                weighted_reasoning_total / len(arm_rows), 2
            ),
            "token_usage_incomplete": sum(
                1
                for row in arm_rows
                if row["metrics"].get("token_usage_complete") is False
            ),
            "repl_calls": repl_calls,
            "repl_failures": repl_failures,
            "repl_failure_rate": round(repl_failures / repl_calls, 4)
            if repl_calls
            else 0.0,
            "inner_tool_calls": inner_calls_total,
            "inner_tool_failures": inner_failures,
            "inner_tool_failure_rate": round(inner_failures / inner_calls_total, 4)
            if inner_calls_total
            else 0.0,
            "failure_classes": failure_classes,
            "tasks_with_any_failure": tasks_with_failure,
            "tasks_with_repl_failure": tasks_with_repl_failure,
            "tasks_with_inner_failure": tasks_with_inner_failure,
            "tasks_affected_rate": round(tasks_with_failure / len(arm_rows), 4),
            "success_with_failure": success_with_failure,
            "timed_out": sum(1 for row in arm_rows if row.get("timed_out")),
            "exit_nonzero": sum(
                1 for row in arm_rows if row.get("exit_code") not in (0, 1)
            ),
            "weighted_tokens": weighted,
        }
    by_category: dict[str, Any] = {}
    categories = sorted({row["category"] for row in rows})
    for category in categories:
        subset = [row for row in rows if row["category"] == category]
        by_category[category] = aggregate_rows_simple(subset, arms)
    return {"arms": arms_agg, "by_category": by_category}


def aggregate_rows_simple(
    rows: list[dict[str, Any]], arms: list[str]
) -> dict[str, Any]:
    out = {}
    for arm in arms:
        all_arm_rows = [row for row in rows if row["arm"] == arm]
        arm_rows = [
            row for row in all_arm_rows if not row["metrics"].get("infra_failure")
        ]
        if not arm_rows:
            continue
        successes = [row for row in arm_rows if row["metrics"].get("success")]
        tokens = sum(int(row["metrics"].get("tokens", 0)) for row in arm_rows)
        calls = sum(int(row["metrics"].get("repl_calls", 0)) for row in arm_rows)
        repl_failures = sum(
            int(row["metrics"].get("repl_failures", 0)) for row in arm_rows
        )
        inner_failures = sum(
            int(row["metrics"].get("inner_tool_failures", 0)) for row in arm_rows
        )
        out[arm] = {
            "tasks": len(arm_rows),
            "attempted": len(all_arm_rows),
            "infra_failed": len(all_arm_rows) - len(arm_rows),
            "successes": len(successes),
            "success_rate": round(len(successes) / len(arm_rows), 4),
            "mean_tokens": round(tokens / len(arm_rows), 2),
            "tokens_per_success": round(tokens / len(successes), 2)
            if successes
            else None,
            "mean_calls": round(calls / len(arm_rows), 2),
            "calls_per_success": round(calls / len(successes), 2)
            if successes
            else None,
            "repl_failures": repl_failures,
            "inner_tool_failures": inner_failures,
            "tasks_with_any_failure": sum(
                1 for row in arm_rows if row["metrics"].get("tool_failures")
            ),
        }
    return out


def render_markdown(
    label: str,
    rows: list[dict[str, Any]],
    agg: dict[str, Any],
    provenance: dict[str, Any],
) -> str:
    arms = list(agg["arms"].keys())
    lines = [f"# Harness-level Linux 6.12 benchmark - {label}", ""]
    lines.append(
        f"Model: {MODEL}, provider: {PROVIDER}, effort: {EFFORT or 'provider default'}, max turns: {TURNS}, timeout: {TIMEOUT_S}s"
    )
    lines.append("")
    lines.append(
        "Workspace: /tmp/opencode/linux-kernel-bench (curated Linux 6.12 core kernel, 13,995 files, 13,177 C/H)."
    )
    lines.append("")
    lines.append("Sources: " + json.dumps(provenance, sort_keys=True))
    lines.append("")
    lines.append("## Overall")
    lines.append("")
    lines.append(
        "| arm | success | mean tokens | tokens/success | mean calls | calls/success | mean turns | repl failures | inner tool failures | tasks any failure |"
    )
    lines.append("|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|")
    for arm in arms:
        a = agg["arms"][arm]
        lines.append(
            f"| {arm} | {a['successes']}/{a['tasks']} ({a['success_rate'] * 100:.1f}%) | {a['mean_tokens']} | "
            f"{a['tokens_per_success']} | {a['mean_calls']} | {a['calls_per_success']} | {a['mean_turns']} | "
            f"{a['repl_failures']} | {a['inner_tool_failures']} | {a['tasks_with_any_failure']}/{a['tasks']} |"
        )
    lines.append("")
    lines.append(
        "Token cost is the harness weighted token spend (spent ... weighted tokens). Calls are repl cells; inner tool calls are replen.* and ai.* occurrences in model code."
    )
    lines.append(
        "Infrastructure failures (provider 402/refused, harness timeout, run start) are excluded from task/token statistics and counted separately below."
    )
    lines.append("")
    lines.append("| arm | attempted | valid | infra failed | infra classes |")
    lines.append("|---|---:|---:|---:|---|")
    for arm in arms:
        a = agg["arms"][arm]
        lines.append(
            f"| {arm} | {a.get('attempted', a['tasks'])} | {a['tasks']} | {a.get('infra_failed', 0)} | {json.dumps(a.get('infra_failure_classes', {}), sort_keys=True)} |"
        )
    lines.append("")
    lines.append("## Token decomposition (mean per valid row)")
    lines.append("")
    lines.append(
        "| arm | fresh input x4 | cache read x1 | output x12 | reasoning x12 | incomplete usage rows |"
    )
    lines.append("|---|---:|---:|---:|---:|---:|")
    for arm in arms:
        a = agg["arms"][arm]
        lines.append(
            f"| {arm} | {a.get('mean_weighted_input_tokens', 0)} (fresh {a.get('mean_fresh_input_tokens', 0)}) | "
            f"{a.get('mean_cache_read_tokens', 0)} | {a.get('mean_weighted_output_tokens', 0)} | "
            f"{a.get('mean_weighted_reasoning_tokens', 0)} | {a.get('token_usage_incomplete', 0)} |"
        )
    lines.append("")
    lines.append(
        "Weighted input contributes fresh input at 4x and cache reads at 1x; output (including reasoning) contributes 12x."
    )
    lines.append("")
    lines.append("## Tool failure rates")
    lines.append("")
    lines.append(
        "| arm | repl calls | repl failures | repl rate | inner tool calls | inner failures | inner rate | failure classes |"
    )
    lines.append("|---|---:|---:|---:|---:|---:|---:|---|")
    for arm in arms:
        a = agg["arms"][arm]
        lines.append(
            f"| {arm} | {a['repl_calls']} | {a['repl_failures']} | {a['repl_failure_rate'] * 100:.1f}% | "
            f"{a['inner_tool_calls']} | {a['inner_tool_failures']} | {a['inner_tool_failure_rate'] * 100:.1f}% | "
            f"{json.dumps(a['failure_classes'], sort_keys=True)} |"
        )
    lines.append("")
    lines.append(
        "Failure layers are separate: repl_cell is a failed cell from tool_call.finished ok=false; repl_tool/harness_worker/index_environment are inner REPL-Tool failures from tools.lifecycle.jsonl; agent_argument is model misuse of a valid tool."
    )
    lines.append("")
    lines.append("## Per category")
    lines.append("")
    for category, per_arm in agg["by_category"].items():
        lines.append(f"### {category}")
        lines.append("")
        lines.append(
            "| arm | success | mean tokens | tokens/success | mean calls | repl failures | inner failures |"
        )
        lines.append("|---|---:|---:|---:|---:|---:|---:|")
        for arm in arms:
            a = per_arm.get(arm)
            if not a:
                continue
            lines.append(
                f"| {arm} | {a['successes']}/{a['tasks']} | {a['mean_tokens']} | {a['tokens_per_success']} | "
                f"{a['mean_calls']} | {a['repl_failures']} | {a['inner_tool_failures']} |"
            )
        lines.append("")
    lines.append("## Per task")
    lines.append("")
    lines.append(
        "| task | category | "
        + " | ".join(f"{arm} success/tokens/calls/fail" for arm in arms)
        + " |"
    )
    lines.append("|---|---|" + "---|" * len(arms))
    by_task: dict[str, dict[str, dict[str, Any]]] = {}
    categories: dict[str, str] = {}
    for row in rows:
        by_task.setdefault(row["task"], {})[row["arm"]] = row
        categories[row["task"]] = row["category"]
    for task_id in sorted(by_task):
        cells = []
        for arm in arms:
            row = by_task[task_id].get(arm)
            if row is None:
                cells.append("-")
                continue
            m = row["metrics"]
            fail = int(m.get("repl_failures", 0)) + int(m.get("inner_tool_failures", 0))
            cells.append(
                f"{'PASS' if m.get('success') else 'FAIL'} / {m.get('tokens', 0)} / {m.get('repl_calls', 0)} / {fail}"
            )
        lines.append(
            f"| {task_id} | {categories[task_id]} | " + " | ".join(cells) + " |"
        )
    lines.append("")
    lines.append("## Per-task failure detail")
    lines.append("")
    for task_id in sorted(by_task):
        for arm in arms:
            row = by_task[task_id].get(arm)
            if row is None:
                continue
            failures = row["metrics"].get("tool_failures") or []
            score = row["metrics"].get("score", {})
            if failures or not row["metrics"].get("success"):
                lines.append(
                    f"- **{task_id} / {arm}**: success={row['metrics'].get('success')} score="
                    f"recall={score.get('recall')} precision={score.get('precision')} f1={score.get('f1')} "
                    f"failures={len(failures)}"
                )
                for failure in failures[:6]:
                    lines.append(
                        f"  - {failure.get('layer')}/{failure.get('class')} ({failure.get('binding')}): {str(failure.get('detail', ''))[:240]}"
                    )
    lines.append("")
    return "\n".join(lines)


def main() -> int:
    global OPENCODE_PROXY_URL, TURNS, TIMEOUT_S, EFFORT, CELL_TIMEOUT_MS
    parser = argparse.ArgumentParser()
    parser.add_argument("--label", default="harness-iteration1")
    parser.add_argument("--arms", default="knowledge,naive_db,naive_grep")
    parser.add_argument("--tasks", default="")
    parser.add_argument("--reps", type=int, default=1)
    parser.add_argument("--workers", type=int, default=3)
    parser.add_argument("--turns", type=int, default=TURNS)
    parser.add_argument("--timeout", type=float, default=TIMEOUT_S)
    parser.add_argument(
        "--effort", choices=["low", "medium", "high", "max"], default=None
    )
    parser.add_argument(
        "--cell-timeout",
        type=int,
        default=0,
        help="per-cell timeout in ms; 0 keeps replen default",
    )
    parser.add_argument("--report-dir", default=str(REPORTS))
    args = parser.parse_args()
    TURNS = max(1, int(args.turns))
    TIMEOUT_S = max(1.0, float(args.timeout))
    if args.effort is not None:
        EFFORT = str(args.effort)
    if args.cell_timeout > 0:
        CELL_TIMEOUT_MS = int(args.cell_timeout)
    proxy = None
    if PROVIDER == "opencode":
        from opencode_proxy import OpenCodeProxy

        proxy = OpenCodeProxy()
        proxy.start()
        OPENCODE_PROXY_URL = proxy.base_url
    try:
        return _run_benchmark(args)
    finally:
        if proxy is not None:
            proxy.stop()


def _run_benchmark(args: argparse.Namespace) -> int:
    ws_info = ensure_workspace()
    data = json.loads(TASKS_PATH.read_text(encoding="utf-8"))
    tasks = data["tasks"]
    if args.tasks:
        selected = {item.strip() for item in args.tasks.split(",") if item.strip()}
        tasks = [
            task
            for task in tasks
            if task["id"] in selected or task["category"] in selected
        ]
    arms = [item.strip() for item in args.arms.split(",") if item.strip()]
    arm_workspaces = prepare_arm_workspaces(arms)
    empty_bundle = arm_workspaces.pop("__empty_bundle__")
    run_root = RUNS_ROOT / args.label
    run_root.mkdir(parents=True, exist_ok=True)
    rows: list[dict[str, Any]] = []
    started = time.time()

    def run_arm(arm: str) -> list[dict[str, Any]]:
        arm_rows: list[dict[str, Any]] = []
        for task in tasks:
            for rep in range(1, args.reps + 1):
                try:
                    row = run_one(
                        task,
                        arm,
                        rep,
                        args.label,
                        arm_workspaces[arm],
                        empty_bundle,
                        run_root,
                    )
                except Exception as error:  # noqa: BLE001
                    row = {
                        "label": args.label,
                        "arm": arm,
                        "task": task["id"],
                        "category": task.get("category", ""),
                        "replicate": rep,
                        "exit_code": -1,
                        "elapsed_s": 0.0,
                        "timed_out": False,
                        "run_dir": "",
                        "metrics": {
                            "success": False,
                            "tokens": 0,
                            "repl_calls": 0,
                            "repl_failures": 1,
                            "inner_tool_failures": 1,
                            "failure_classes": {"runner": 1},
                            "tool_failures": [
                                {
                                    "layer": "runner",
                                    "class": "runner",
                                    "detail": repr(error),
                                }
                            ],
                            "score": {
                                "success": False,
                                "step_successes": 0,
                                "step_total": 1,
                            },
                        },
                    }
                arm_rows.append(row)
                m = row["metrics"]
                print(
                    f"{arm:10s} {task['id']:30s} rep={rep} success={m.get('success')} tokens={m.get('tokens')} "
                    f"calls={m.get('repl_calls')} repl_fail={m.get('repl_failures')} inner_fail={m.get('inner_tool_failures')} "
                    f"time={row['elapsed_s']}s",
                    flush=True,
                )
        return arm_rows

    with concurrent.futures.ThreadPoolExecutor(
        max_workers=max(1, min(args.workers, len(arms)))
    ) as pool:
        futures = [pool.submit(run_arm, arm) for arm in arms]
        for future in concurrent.futures.as_completed(futures):
            rows.extend(future.result())
    rows.sort(key=lambda row: (row["task"], row["arm"], row["replicate"]))
    agg = aggregate_rows(rows, arms)
    payload = {
        "label": args.label,
        "model": MODEL,
        "provider": PROVIDER,
        "effort": EFFORT,
        "turns": TURNS,
        "workspace": ws_info,
        "sources": data.get("sources"),
        "rows": rows,
        "aggregates": agg,
        "elapsed_s": round(time.time() - started, 1),
    }
    report_dir = Path(args.report_dir)
    report_dir.mkdir(parents=True, exist_ok=True)
    out = report_dir / f"harness-{args.label}.json"
    out.write_text(
        json.dumps(payload, indent=2, sort_keys=True) + "\n", encoding="utf-8"
    )
    md = out.with_suffix(".md")
    md.write_text(
        render_markdown(args.label, rows, agg, data.get("sources", {})),
        encoding="utf-8",
    )
    print(f"wrote {out} and {md}")
    for arm, a in agg["arms"].items():
        print(
            f"SUMMARY {arm}: success={a['successes']}/{a['tasks']} mean_tokens={a['mean_tokens']} "
            f"tokens_per_success={a['tokens_per_success']} mean_calls={a['mean_calls']} "
            f"calls_per_success={a['calls_per_success']} repl_failures={a['repl_failures']} "
            f"inner_failures={a['inner_tool_failures']} tasks_with_failure={a['tasks_with_any_failure']}/{a['tasks']}"
        )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
