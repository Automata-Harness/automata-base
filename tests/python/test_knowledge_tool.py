"""Tests for the pointer-only knowledge REPL-Tool package."""

from __future__ import annotations

import json
import sqlite3
import sys
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "repl-tools" / "knowledge"))
import knowledge  # noqa: E402


def _workspace(tmp_path: Path) -> Path:
    (tmp_path / "crates" / "demo" / "src").mkdir(parents=True)
    (tmp_path / "docs").mkdir()
    (tmp_path / "crates" / "demo" / "src" / "lib.rs").write_text(
        """/// Parse the demo package manifest and validate its entries.
pub fn parse_manifest(path: &str) -> Result<(), String> {
    // reads a tool package manifest file
    Ok(())
}

/// Compute the reverse closure of a node under a depth bound.
pub fn transitive_impact(depth: usize) -> usize {
    depth
}

#[test]
fn a_test_helper_for_manifest_parsing() {}
""",
        encoding="utf-8",
    )
    (tmp_path / "docs" / "guide.md").write_text(
        "# Demo guide\n\n## Trust boundary\n\nThe containment boundary uses a sandbox and permission broker.\n",
        encoding="utf-8",
    )
    config = tmp_path / ".replen" / "knowledge" / "config.toml"
    config.parent.mkdir(parents=True)
    config.write_text(
        """[[target]]
id = "codename/kestrel"
source = "path:crates/demo/src/lib.rs"
brief = "Kestrel is the demo manifest parser."
labels = ["kestrel", "manifest"]

[[target]]
id = "spec/lighthouse"
source = "url:https://example.invalid/lighthouse"
brief = "Lighthouse is an external pointer-only specification."
labels = ["lighthouse"]

[[target]]
id = "note/short"
source = "inline"
text = "The short inline annotation payload."
brief = "A short annotation."
labels = ["annotation"]
""",
        encoding="utf-8",
    )
    return tmp_path


def test_index_search_returns_pointers_only(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    workspace = _workspace(tmp_path)
    monkeypatch.chdir(workspace)
    monkeypatch.delenv("REPLEN_WORKSPACE_ROOT", raising=False)
    refresh = knowledge.refresh()
    assert refresh["ok"] is True
    assert refresh["indexed_files"] == 2
    status = knowledge.status()
    assert status["fresh"] is True
    assert status["kinds"]["symbol"] >= 2
    assert status["kinds"]["external"] == 1
    assert status["kinds"]["short_text"] == 1
    result = knowledge.search(["parse the demo package manifest"], limit=5)
    assert result["results"]
    top = result["results"][0]
    assert top["target"]["path"] == "crates/demo/src/lib.rs"
    # file/range/symbol targets never carry source text in search responses
    serialized = json.dumps(result)
    assert "pub fn parse_manifest" not in serialized
    assert "text" not in top["target"]
    node = knowledge.node(top["target"]["id"])
    assert "text" not in node["target"]
    assert node["target"]["path"] == "crates/demo/src/lib.rs"
    symbols = knowledge.search(
        ["parse the demo package manifest"], kinds=["symbol"], limit=5, detail=True
    )
    assert symbols["results"]
    assert any(r["target"]["name"] == "parse_manifest" for r in symbols["results"])
    # the inline short_text is the one payload a target can carry
    short = knowledge.search(["short inline annotation payload"], kinds=["short_text"])
    assert (
        short["results"][0]["target"]["text"] == "The short inline annotation payload."
    )
    # external target returns only url and brief, no fetched content
    ext = knowledge.search(
        ["Lighthouse external pointer specification"], kinds=["external"]
    )
    assert (
        ext["results"][0]["target"]["id"] == "external:spec/lighthouse"
        or ext["results"][0]["target"]["id"] == "external:lighthouse"
    )
    assert "url" in ext["results"][0]["target"]


def test_incremental_refresh_and_delete(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    workspace = _workspace(tmp_path)
    monkeypatch.chdir(workspace)
    monkeypatch.delenv("REPLEN_WORKSPACE_ROOT", raising=False)
    first = knowledge.refresh()
    source = workspace / "crates" / "demo" / "src" / "lib.rs"
    source.write_text(
        source.read_text(encoding="utf-8")
        + "\n/// A newly added helper.\npub fn newly_added() -> usize { 1 }\n",
        encoding="utf-8",
    )
    second = knowledge.refresh()
    assert second["revision"] == first["revision"] + 1
    assert second["updated_files"] == 1
    found = knowledge.search(["newly added helper"], kinds=["symbol"], limit=5)
    assert any(
        r["target"]["path"] == "crates/demo/src/lib.rs" for r in found["results"]
    )
    (workspace / "docs" / "guide.md").unlink()
    third = knowledge.refresh()
    assert third["removed_files"] == 1
    assert knowledge.search(["trust boundary sandbox"], limit=5)["matched"] == 0


def test_ranking_aliases_and_abstention(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    workspace = _workspace(tmp_path)
    monkeypatch.chdir(workspace)
    monkeypatch.delenv("REPLEN_WORKSPACE_ROOT", raising=False)
    knowledge.refresh()
    # docstring/behaviour query finds the production symbol, not the test helper
    result = knowledge.search(
        ["compute reverse closure node depth bound"], limit=5, detail=True
    )
    names = [r["target"]["name"] for r in result["results"][:3]]
    assert "transitive_impact" in names
    assert not any(name.startswith("a_test") for name in names)
    # configured alias ranks the file target first
    alias = knowledge.search(["Kestrel"], limit=5)
    assert alias["results"][0]["target"]["path"] == "crates/demo/src/lib.rs"
    # no-gold query abstains instead of returning weak matches
    negative = knowledge.search(["blorptastic zizzle quux"], limit=5)
    assert negative["matched"] == 0
    assert negative["results"] == []
    # A long query echo must not consume the result budget or empty the response.
    long_query = "parse the demo package manifest " + "filler " * 2000
    long_result = knowledge.search([long_query], limit=5)
    assert long_result["results"]
    tiny_budget = knowledge.search(
        ["parse the demo package manifest"], limit=5, budget_tokens=64
    )
    assert tiny_budget["results"]


def test_repl_tool_manifest_binds_through_runtime(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    from replen_runtime.repl_tools import install

    workspace = _workspace(tmp_path)
    monkeypatch.chdir(workspace)
    monkeypatch.delenv("REPLEN_WORKSPACE_ROOT", raising=False)
    package = ROOT / "repl-tools" / "knowledge"
    manifest = (package / "tool.toml").read_text(encoding="utf-8")
    assert 'namespace = "knowledge"' in manifest
    descriptor = [
        {
            "name": "knowledge",
            "namespace": "knowledge",
            "description": "test knowledge package",
            "directory": str(package),
            "permissions": {
                "filesystem": [
                    {"access": "read", "path": "."},
                    {"access": "write", "path": "."},
                ],
                "network": False,
                "subprocess": False,
            },
            "tools": [
                {
                    "name": "status",
                    "module": "knowledge",
                    "attribute": "status",
                    "description": "status",
                },
                {
                    "name": "search",
                    "module": "knowledge",
                    "attribute": "search",
                    "description": "search",
                },
            ],
        }
    ]
    monkeypatch.setenv("REPLEN_REPL_TOOLS", json.dumps(descriptor))
    root = install()
    assert "knowledge" in root.namespaces
    answer = root.knowledge.status()
    assert answer["ok"] is True
    found = root.knowledge.search(["parse_manifest"], limit=3)
    assert found["results"]


def test_c_symbol_extraction_returns_pointer_range(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    workspace = tmp_path / "cworkspace"
    (workspace / "kernel").mkdir(parents=True)
    (workspace / "kernel" / "demo.c").write_text(
        """// SPDX-License-Identifier: GPL-2.0
/* Demo kernel source. */
/**
 * demo_handler - handle a demo request
 * @arg: the argument
 */
int demo_handler(int arg)
{
    int helper = arg + 1;
    return helper;
}

struct demo_state {
    int count;
};

#define DEMO_FLAG 7
""",
        encoding="utf-8",
    )
    monkeypatch.chdir(workspace)
    monkeypatch.delenv("REPLEN_WORKSPACE_ROOT", raising=False)
    refresh = knowledge.refresh()
    assert refresh["indexed_files"] == 1
    result = knowledge.search(
        ["demo_handler", "handle a demo request"],
        kinds=["symbol"],
        limit=5,
        detail=True,
    )
    assert result["results"]
    top = result["results"][0]
    assert top["target"]["kind"] == "symbol"
    assert top["target"]["path"] == "kernel/demo.c"
    assert top["target"]["name"] == "demo_handler"
    start, end = top["target"]["range"]
    assert start <= 7 <= end
    assert top["target"]["signature"] == "int demo_handler(int arg)"
    byte_start, byte_end = top["target"]["byte_range"]
    source = (workspace / "kernel" / "demo.c").read_bytes()
    assert source[byte_start:byte_end].decode().startswith("int demo_handler")
    assert "text" not in top["target"]
    assert "return helper" not in json.dumps(result)
    node = knowledge.node(top["target"]["id"])
    assert "text" not in node["target"]


def test_kernel_callers_and_global_tables_are_indexed(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    workspace = tmp_path / "kworkspace"
    (workspace / "fs").mkdir(parents=True)
    (workspace / "fs" / "read_write.c").write_text(
        """ssize_t vfs_read(struct file *file)
{
    return 0;
}

ssize_t ksys_read(struct file *file)
{
    return vfs_read(file);
}

static struct file_operations ext4_file_operations = {
    .read_iter = ext4_file_read_iter,
};
""",
        encoding="utf-8",
    )
    monkeypatch.chdir(workspace)
    monkeypatch.delenv("REPLEN_WORKSPACE_ROOT", raising=False)
    knowledge.refresh()
    callers = knowledge.search(
        ["Which functions directly call vfs_read?"],
        kinds=["symbol"],
        limit=5,
        detail=True,
    )
    names = [r["target"]["name"] for r in callers["results"]]
    assert names and names[0] == "ksys_read"
    table = knowledge.search(
        ["Through which ops-table variable is ext4_file_read_iter bound?"],
        kinds=["symbol"],
        limit=5,
        detail=True,
    )
    assert table["results"][0]["target"]["name"] == "ext4_file_operations"


def test_parent_index_scope_is_selectable(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    parent = tmp_path / "parent"
    child = parent / "child"
    _workspace(parent)
    child.mkdir(parents=True)
    _workspace(child)
    monkeypatch.delenv("REPLEN_WORKSPACE_ROOT", raising=False)
    monkeypatch.chdir(parent)
    knowledge.refresh()
    monkeypatch.chdir(child)
    knowledge.refresh()
    # default scope only sees the child repository
    current = knowledge.search(["parse_manifest"], limit=5, detail=True)
    assert all(
        r["target"]["path"].startswith("crates/demo") for r in current["results"]
    )
    assert current["results"]
    # parent INDEX context is an explicit layer, not a default
    parent_index = knowledge.search(
        ["Kestrel"],
        scope={"include": ["current", "parent_index"]},
        limit=5,
        detail=True,
    )
    assert any(
        r["target"]["path"].startswith("crates/demo") for r in parent_index["results"]
    )
    # full parent search is selectable
    parent_full = knowledge.search(
        ["parse_manifest"], scope={"include": ["parent@1"]}, limit=5, detail=True
    )
    assert any(r["target"]["unit"] == "parent@1" for r in parent_full["results"])


def test_pointer_metadata_batch_resolve_and_call_graph(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    workspace = tmp_path / "pworkspace"
    (workspace / "fs").mkdir(parents=True)
    source = """ssize_t vfs_read(struct file *file)
{
    return 0;
}

ssize_t ksys_read(struct file *file)
{
    return vfs_read(file);
}

static struct file_operations ext4_file_operations = {
    .read_iter = ext4_file_read_iter,
};
"""
    (workspace / "fs" / "read_write.c").write_text(source, encoding="utf-8")
    monkeypatch.chdir(workspace)
    monkeypatch.delenv("REPLEN_WORKSPACE_ROOT", raising=False)
    knowledge.refresh()
    result = knowledge.search(["vfs_read"], kinds=["symbol"], limit=2)
    top = result["results"][0]
    assert top["match"] == {"kind": "exact_symbol"}
    assert top["closeness"] >= 0.95 and top["confidence"] == "high"
    assert top["suggested_action"] == "answer"
    assert result["suggested_action"] == "answer" and result["score_gap"] >= 0.0
    assert result["guidance"].startswith("answer now")
    assert "labels" not in top and "hash" not in top and "fused" not in top
    assert (
        "byte_range" not in top["target"] and "score" not in top and "basis" not in top
    )
    assert top["target"]["signature"] == "ssize_t vfs_read(struct file *file)"
    detailed = knowledge.search(["vfs_read"], kinds=["symbol"], limit=1, detail=True)
    detailed_top = detailed["results"][0]
    assert detailed_top["match"]["aspect"] == "vfs_read"
    assert detailed_top["basis"] == "exact"
    assert "labels" in detailed_top
    byte_start, byte_end = detailed_top["target"]["byte_range"]
    assert source.encode()[byte_start:byte_end].decode().startswith("ssize_t vfs_read")
    batch = knowledge.resolve_many(
        ["vfs_read", "ksys_read", "ext4_file_operations", "missing_symbol"]
    )
    assert batch["matched"] == 3
    assert batch["suggested_action"] == "inspect_top"
    assert batch["guidance"].startswith("exact pointers resolved")
    single = knowledge.resolve_many(["vfs_read"])
    assert single["suggested_action"] == "answer"
    by_query = {item["query"]: item for item in batch["results"]}
    assert by_query["vfs_read"]["matches"][0]["target"]["range"] == [1, 4]
    assert by_query["ksys_read"]["matches"][0]["target"]["range"] == [6, 9]
    assert by_query["missing_symbol"]["matched"] is False
    vfs_id = by_query["vfs_read"]["matches"][0]["target"]["id"]
    ksys_id = by_query["ksys_read"]["matches"][0]["target"]["id"]
    vfs_node = knowledge.node(vfs_id)
    assert any(
        link["kind"] == "called_by" and link.get("id") == ksys_id
        for link in vfs_node["links"]
    )
    ksys_node = knowledge.node(ksys_id)
    assert any(
        link["kind"] == "calls" and link.get("id") == vfs_id
        for link in ksys_node["links"]
    )
    graph_hit = knowledge.search(["vfs_read"], kinds=["symbol"], limit=5, detail=True)
    assert any(r["scores"].get("graph", 0.0) > 0.0 for r in graph_hit["results"])
    caller = knowledge.search(
        ["Which functions directly call vfs_read?"],
        kinds=["symbol"],
        limit=5,
        detail=True,
    )
    assert caller["results"][0]["target"]["name"] == "ksys_read"
    assert caller["results"][0]["match"]["kind"] == "caller"
    assert caller["results"][0]["confidence"] == "high"
    assert caller["results"][0]["suggested_action"] == "answer"
    multi = knowledge.search(
        ["vfs_read", "ksys_read"], kinds=["symbol"], limit=5, detail=True
    )
    assert multi["aspect_results"]["vfs_read"] is not None
    assert multi["aspect_results"]["ksys_read"] is not None
    table_id = by_query["ext4_file_operations"]["matches"][0]["target"]["id"]
    table_links = knowledge.node(table_id)["links"]
    assert any(link["kind"] == "ops_table" for link in table_links)
    assert any(link["kind"] == "type_ref" for link in table_links)


def test_closeness_contract_graph_edges_and_multihop_activation(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    workspace = tmp_path / "graphworkspace"
    (workspace / "fs").mkdir(parents=True)
    source = """#include <linux/fs.h>
#include "local.h"
#define GRAPH_FLAG 1
ssize_t alpha_handler(struct file *file)
{
    return beta_handler(file);
}
ssize_t beta_handler(struct file *file)
{
    return gamma_handler(file);
}
ssize_t gamma_handler(struct file *file)
{
    int flag = GRAPH_FLAG;
    return flag;
}
static struct file_operations graph_file_operations = {
    .read_iter = alpha_handler,
};
"""
    (workspace / "fs" / "graph.c").write_text(source, encoding="utf-8")
    monkeypatch.chdir(workspace)
    monkeypatch.delenv("REPLEN_WORKSPACE_ROOT", raising=False)
    knowledge.refresh()
    status = knowledge.status()
    assert status["closeness_model"] == "lexical+graph"
    for kind in ("includes", "macro_ref", "ops_table", "type_ref", "calls"):
        assert status["edges"].get(kind, 0) > 0, kind
    # Spreading activation reaches a two-hop callee (alpha -> beta -> gamma).
    search_alpha = knowledge.search(
        ["alpha_handler"], kinds=["symbol"], limit=10, detail=True
    )
    gamma_rows = [
        row
        for row in search_alpha["results"]
        if row["target"].get("name") == "gamma_handler"
    ]
    assert gamma_rows
    gamma = gamma_rows[0]
    assert gamma["scores"].get("graph", 0.0) > 0.0
    assert any(
        "calls:beta_handler" in item or "called_by" in item
        for item in gamma["scores"].get("via", [])
    )
    gamma_node = knowledge.node(gamma["target"]["id"])
    assert any(
        link["kind"] == "macro_ref" and link.get("name") == "GRAPH_FLAG"
        for link in gamma_node["links"]
    )
    # Exact path lookup resolves the file, not every symbol that lives in it.
    path_search = knowledge.search(["fs/graph.c"], kinds=["file"], limit=3)
    path_top = path_search["results"][0]
    assert path_top["target"]["kind"] == "file"
    assert path_top["match"]["kind"] == "exact_path"
    assert path_top["closeness"] >= 0.95 and path_top["confidence"] == "high"
    file_node = knowledge.node(path_top["target"]["id"])
    assert any(
        link["kind"] == "includes" and link.get("name") == "linux/fs.h"
        for link in file_node["links"]
    )
    # A long report mentions an identifier but does not become exact_symbol.
    report = knowledge.search(
        ["Crash report: alpha_handler was invoked while handling a file request"],
        kinds=["symbol"],
        limit=5,
        detail=True,
    )
    report_top = report["results"][0]
    assert report_top["match"]["kind"] == "identifier_mentioned"
    assert report_top["match"]["aspect"].startswith("Crash report:")
    assert report_top["confidence"] in {"medium", "low"}
    assert report_top["suggested_action"] != "answer"
    for row in report["results"]:
        assert 0.0 <= row["closeness"] <= 1.0
        assert row["score"] == round(row["closeness"] * 100.0, 1)
        assert row["confidence"] in {"high", "medium", "low", "none"}
        assert row["suggested_action"] in {
            "answer",
            "inspect_top",
            "refine_query",
            "abstain",
        }
        assert row["basis"] in {
            "exact",
            "identifier",
            "lexical",
            "lexical+graph",
            "graph",
        }
    negative = knowledge.search(["blorptastic zizzle quux"], limit=5)
    assert negative["matched"] == 0 and negative["results"] == []
    assert negative["suggested_action"] == "abstain" and negative[
        "guidance"
    ].startswith("no close match")


def test_compact_default_contract_and_caller_answers(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    workspace = tmp_path / "compactworkspace"
    (workspace / "fs").mkdir(parents=True)
    (workspace / "fs" / "read_write.c").write_text(
        """ssize_t vfs_read(struct file *file)
{
    return 0;
}

ssize_t ksys_read(struct file *file)
{
    return vfs_read(file);
}

ssize_t ksys_pread64(struct file *file)
{
    return vfs_read(file);
}
""",
        encoding="utf-8",
    )
    monkeypatch.chdir(workspace)
    monkeypatch.delenv("REPLEN_WORKSPACE_ROOT", raising=False)
    knowledge.refresh()
    callers = knowledge.search(["Which functions directly call vfs_read?"], limit=5)
    assert callers["suggested_action"] == "answer"
    assert {entry["name"] for entry in callers["answers"]} == {
        "ksys_read",
        "ksys_pread64",
    }
    assert "ksys_read" in callers["guidance"] and "ksys_pread64" in callers["guidance"]
    top = callers["results"][0]
    assert {"id", "kind", "path", "range", "name", "signature"} <= set(top["target"])
    assert "byte_range" not in top["target"]
    assert top["match"] == {"kind": "caller"}
    assert {"closeness", "confidence", "suggested_action"} <= set(top)
    assert "score" not in top and "basis" not in top and "brief" not in top
    for key in ("query", "scope", "layers", "provenance", "freshness", "budget"):
        assert key not in callers

    detailed = knowledge.search(["vfs_read"], limit=1, detail=True)
    assert {"provenance", "freshness", "budget"} <= set(detailed)
    detail_top = detailed["results"][0]
    assert detail_top["match"]["aspect"] == "vfs_read"
    assert detail_top["match"]["matched_terms"] == ["vfs_read"]
    assert "labels" in detail_top and "scores" in detail_top
    assert "byte_range" in detail_top["target"]

    batch = knowledge.resolve_many(["vfs_read", "missing"])
    match = batch["results"][0]["matches"][0]
    assert "target" in match and "confidence" in match
    assert "brief" not in match and "match" not in match and "score" not in match
    assert batch["results"][1]["matched"] is False

    vfs_id = batch["results"][0]["matches"][0]["target"]["id"]
    node = knowledge.node(vfs_id)
    caller_link = next(link for link in node["links"] if link["kind"] == "called_by")
    assert (
        caller_link["name"] == "ksys_read" and caller_link["path"] == "fs/read_write.c"
    )
    assert "target" not in caller_link and "id" in caller_link
    assert "provenance" not in node
    full_node = knowledge.node(vfs_id, detail=True)
    assert any(
        link["kind"] == "called_by" and link["target"]["id"] == caller_link["id"]
        for link in full_node["links"]
    )


def test_report_search_strips_noise_and_prefers_mentioned_source_path(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    workspace = tmp_path / "reportworkspace"
    (workspace / "fs").mkdir(parents=True)
    (workspace / "fs" / "demo.c").write_text(
        """ssize_t target_fn(struct file *file)
{
    return 0;
}

ssize_t other_fn(struct file *file)
{
    return target_fn(file);
}
""",
        encoding="utf-8",
    )
    monkeypatch.chdir(workspace)
    monkeypatch.delenv("REPLEN_WORKSPACE_ROOT", raising=False)
    knowledge.refresh()
    report = """A Linux kernel bug report is below. Work against the current Linux 6.12 source tree.
Title: assertion failed at fs/demo.c (12)
Description:
processor       : 0
vendor_id       : GenuineIntel
flags           : fpu vme de pse tsc msr pae mce cx8 apic sep
lspci -vvvx
00:00.0 Host bridge: Intel Corp. Memory Controller Hub (rev 05)
Capabilities: [40] Power Management version 3
[   20.493928] WARNING: CPU: 2 PID: 3162 at fs/demo.c:1 target_fn+0x1e2/0x1f0()
Modules linked in: noise_module
When finished, end with a fenced block exactly like:
```answer
<symbol>|<repo/relative/path>
```
"""
    result = knowledge.search(report=report, limit=3, detail=True)
    assert result["results"][0]["target"]["name"] == "target_fn"
    assert result["results"][0]["target"]["path"] == "fs/demo.c"
    query_text = " ".join(result["query"]["aspects"]).lower()
    assert "vendor_id" not in query_text and "lspci" not in query_text
    assert "host bridge" not in query_text and "noise_module" not in query_text
    with pytest.raises(ValueError, match="report must be a non-empty string"):
        knowledge.search(report="   ")


def test_fingerprint_scan_is_light_and_ttl_cached(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    workspace = _workspace(tmp_path)
    monkeypatch.chdir(workspace)
    monkeypatch.delenv("REPLEN_WORKSPACE_ROOT", raising=False)
    knowledge.refresh()
    knowledge._FINGERPRINT_CACHE.clear()
    calls = 0
    original = knowledge._fingerprint

    def counted(root: Path) -> dict[str, object]:
        nonlocal calls
        calls += 1
        return original(root)

    monkeypatch.setattr(knowledge, "_fingerprint", counted)
    monkeypatch.setattr(knowledge, "FINGERPRINT_TTL_S", 60.0)
    assert knowledge.search(["parse_manifest"], limit=2)["results"]
    assert knowledge.search(["parse_manifest"], limit=2)["results"]
    assert calls == 1

    def forbid_read_bytes(self: Path, *args: object, **kwargs: object) -> bytes:
        raise AssertionError("fingerprint must not read file bodies")

    monkeypatch.setattr(Path, "read_bytes", forbid_read_bytes)
    fingerprint = original(workspace)
    assert int(fingerprint["count"]) >= 2


def test_report_search_accepts_punctuation_free_one_line_report(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    workspace = _workspace(tmp_path)
    (workspace / "net" / "mac80211").mkdir(parents=True)
    (workspace / "net" / "mac80211" / "cfg.c").write_text(
        """int ieee80211_recalc_txpower(struct ieee80211_vif *vif)
{
    return 0;
}

int ieee80211_set_tx_power(struct ieee80211_vif *vif)
{
    return 0;
}
""",
        encoding="utf-8",
    )
    monkeypatch.chdir(workspace)
    monkeypatch.delenv("REPLEN_WORKSPACE_ROOT", raising=False)
    knowledge.refresh()
    report = (
        "iwlwifi WARNING when setting Tx power with WEXT while in RFKILL "
        "ieee80211_bss_info_change_notify ieee80211_recalc_txpower "
        "ieee80211_set_tx_power cfg80211_wext_siwtxpower "
        "Failed check-sdata-in-driver check flags 0x0"
    )
    assert knowledge._clean_report(report)
    result = knowledge.search(report=report, limit=5)
    assert result["results"]
    assert result["suggested_action"] in {
        "answer",
        "inspect_top",
        "refine_query",
        "abstain",
    }


def test_report_cleaning_drops_wrapped_cpu_flags_but_keeps_punctuation_free_prose() -> (
    None
):
    report = """processor : 0
flags : fpu vme de pse tsc msr pae mce cx8 apic sep
pni pclmulqdq dtes64 monitor ds_cpl vmx smx est tm2

ffffffff81dadc75 ffff88040aff7b68 ffffffff819c6a7d ffff88040aff7bb8
iwlwifi WARNING when setting Tx power with WEXT while in RFKILL
"""
    cleaned = knowledge._clean_report(report)
    assert "pclmulqdq" not in cleaned
    assert "fpu" not in cleaned
    assert "ffffffff" not in cleaned
    assert "iwlwifi WARNING when setting Tx power with WEXT while in RFKILL" in cleaned


def test_report_search_noise_only_report_falls_back_without_crashing(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    workspace = _workspace(tmp_path)
    monkeypatch.chdir(workspace)
    monkeypatch.delenv("REPLEN_WORKSPACE_ROOT", raising=False)
    knowledge.refresh()
    report = """vendor_id : GenuineIntel
flags : fpu vme de pse tsc msr pae mce cx8 apic sep
00:00.0 Host bridge: Intel Corp. Memory Controller Hub (rev 05)
lspci -vvvx
"""
    result = knowledge.search(report=report, limit=5)
    assert isinstance(result["results"], list)
    assert result["suggested_action"] in {
        "answer",
        "inspect_top",
        "refine_query",
        "abstain",
    }


@pytest.mark.parametrize(
    ("label", "report"),
    [
        pytest.param("punctuation", "!!! ??? --- ...", id="punctuation-only"),
        pytest.param("stopwords", "the and of to with from into", id="stopwords-only"),
        pytest.param(
            "long-line", " ".join(["iwlwifi"] * 2000), id="long-punctuation-free-line"
        ),
        pytest.param("unicode", "内核 崩溃 报告 无线 驱动", id="unicode"),
        pytest.param(
            "whitespace", "  alpha\tbeta\n\n  gamma   delta  ", id="repeated-whitespace"
        ),
    ],
)
def test_report_search_degenerate_reports_return_envelope(
    label: str,
    report: str,
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    workspace = _workspace(tmp_path)
    monkeypatch.chdir(workspace)
    monkeypatch.delenv("REPLEN_WORKSPACE_ROOT", raising=False)
    knowledge.refresh()
    result = knowledge.search(report=report, limit=3)
    assert result["suggested_action"] in {
        "answer",
        "inspect_top",
        "refine_query",
        "abstain",
    }, label
    assert isinstance(result["results"], list)
    assert isinstance(result["guidance"], str)


def test_report_search_rejects_blank_report() -> None:
    for report in ("", "   ", "\n\t"):
        with pytest.raises(ValueError, match="report must be a non-empty string"):
            knowledge.search(report=report)


def test_search_without_aspects_or_report_names_both_inputs() -> None:
    with pytest.raises(
        ValueError, match="search requires non-empty aspects or report text"
    ):
        knowledge.search()
    with pytest.raises(
        ValueError, match="search requires non-empty aspects or report text"
    ):
        knowledge.search(aspects=[])


def test_report_search_accepts_all_harness_task_prompts(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    workspace = _workspace(tmp_path)
    monkeypatch.chdir(workspace)
    monkeypatch.delenv("REPLEN_WORKSPACE_ROOT", raising=False)
    knowledge.refresh()
    tasks = json.loads(
        (ROOT / "bench" / "harness" / "tasks_harness.json").read_text(encoding="utf-8")
    )["tasks"]
    assert len(tasks) == 16
    for task in tasks:
        result = knowledge.search(report=task["prompt"], limit=3)
        assert isinstance(result["results"], list), task["id"]
        assert result["suggested_action"] in {
            "answer",
            "inspect_top",
            "refine_query",
            "abstain",
        }


def test_corrupt_index_metadata_does_not_crash_search_node_or_outline(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    workspace = _workspace(tmp_path)
    monkeypatch.chdir(workspace)
    monkeypatch.delenv("REPLEN_WORKSPACE_ROOT", raising=False)
    knowledge.refresh()
    found = knowledge.search(["parse the manifest"], limit=3)
    target_id = found["results"][0]["target"]["id"]
    db = workspace / ".replen" / "knowledge" / "index.sqlite"
    conn = sqlite3.connect(db)
    try:
        conn.execute(
            "UPDATE targets SET labels = ?, extra = ?", ("{bad json", "not json")
        )
        conn.commit()
    finally:
        conn.close()
    search = knowledge.search(["parse the manifest"], limit=3)
    assert isinstance(search["results"], list)
    detail = knowledge.search(["parse the manifest"], limit=3, detail=True)
    assert isinstance(detail["results"], list)
    node = knowledge.node(target_id)
    assert node["target"]["id"] == target_id
    assert isinstance(node["labels"], list)
    detail_node = knowledge.node(target_id, detail=True)
    assert detail_node["target"]["id"] == target_id
    outline = knowledge.outline()
    assert outline["target"]["id"] == "index:workspace"
    assert isinstance(outline["labels"], list)
