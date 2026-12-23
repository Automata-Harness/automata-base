"""Session todo REPL-Tool tests."""

from __future__ import annotations

import json
from pathlib import Path
from typing import TYPE_CHECKING, cast

import pytest
from automata_runtime.namespace import new_namespace

if TYPE_CHECKING:
    from automata_runtime.repl_tools import ToolsRoot

TOOLS = (
    "list_items",
    "show_item",
    "add_item",
    "update_item",
    "start_item",
    "block_item",
    "unblock_item",
    "complete_item",
    "cancel_item",
)
PACKAGE = Path(__file__).resolve().parents[2] / "extensions" / "repl-tools" / "todo"


def _descriptor(root: Path) -> str:
    return json.dumps(
        [
            {
                "name": "todo",
                "namespace": "todo",
                "description": "session todo",
                "directory": str(PACKAGE),
                "permissions": {
                    "filesystem": [
                        {"access": "read", "path": str(root)},
                        {"access": "write", "path": str(root)},
                    ],
                    "network": False,
                    "subprocess": True,
                },
                "tools": [
                    {
                        "name": name,
                        "module": "todo",
                        "attribute": name,
                        "description": name,
                    }
                    for name in TOOLS
                ],
            }
        ]
    )


@pytest.fixture
def todo(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> ToolsRoot:
    session = tmp_path / "s1"
    session.mkdir()
    monkeypatch.setenv("AUTOMATA_SESSION_DIR", str(session))
    monkeypatch.setenv("AUTOMATA_REPL_TOOLS", _descriptor(tmp_path))
    return cast("ToolsRoot", new_namespace()["tools"])


def test_add_list_show_and_dependencies_gate_start(
    todo: ToolsRoot,
) -> None:
    first = todo.todo.add_item(
        "Write the store",
        kind="implement",
        description="Persist the session todolist as versioned JSON.",
        skills=["rust-strict", "development-contracts"],
        checks=[
            {
                "kind": "test",
                "description": "the store compiles",
                "command": "python3 -c 'import sys; sys.exit(0)'",
            }
        ],
    )
    assert first["id"] == "t1"
    assert first["status"] == "open"
    assert first["ready"] is True
    assert first["skills"] == ["rust-strict", "development-contracts"]
    second = todo.todo.add_item("Panel", depends_on=["t1"])
    assert second["ready"] is False
    assert second["blocked_by"] == ["t1"]
    listing = todo.todo.list_items()
    assert listing["counts"]["open"] == 2
    assert [item["id"] for item in listing["items"]] == ["t1", "t2"]
    with pytest.raises(Exception, match="not ready"):
        todo.todo.start_item("t2")
    started = todo.todo.start_item("t1")
    assert started["status"] == "active"
    assert started["active"] is True
    with pytest.raises(Exception, match="frozen after start"):
        todo.todo.update_item("t1", checks=[])
    completed = todo.todo.complete_item("t1")
    assert completed["status"] == "done"
    assert completed["validated_by"] == "checks"
    assert completed["results"]["c1"]["passed"] is True
    assert completed["results"]["c1"]["revision"] == 1
    assert todo.todo.show_item("t2")["ready"] is True


def test_complete_refuses_failed_check_and_records_result(
    todo: ToolsRoot,
) -> None:
    item = todo.todo.add_item(
        "Fix the parser",
        kind="bug",
        description="The split object must close before commit.",
        checks=[
            {
                "kind": "command",
                "command": "python3 -c 'import sys; print(\"boom\"); sys.exit(3)'",
                "description": "the repro fails",
            }
        ],
    )
    item_id = item["id"]
    todo.todo.start_item(item_id)
    with pytest.raises(Exception, match="cannot complete"):
        todo.todo.complete_item(item_id)
    shown = todo.todo.show_item(item_id)
    assert shown["status"] == "active"
    assert shown["results"]["c1"]["passed"] is False
    assert shown["results"]["c1"]["exit_code"] == 3
    assert "boom" in shown["results"]["c1"]["output"]
    assert shown["validated_by"] is None


def test_expected_exit_and_timeout_are_executed_by_the_tool(
    todo: ToolsRoot,
) -> None:
    expected = todo.todo.add_item(
        "Expected failure",
        checks=[
            {
                "command": "python3 -c 'import sys; sys.exit(7)'",
                "expect_exit": 7,
                "description": "exits seven",
            }
        ],
    )
    todo.todo.start_item(expected["id"])
    done = todo.todo.complete_item(expected["id"])
    assert done["status"] == "done"
    assert done["results"]["c1"]["exit_code"] == 7

    slow = todo.todo.add_item(
        "Times out",
        checks=[
            {
                "command": "python3 -c 'import time; time.sleep(5)'",
                "timeout_s": 0.2,
                "description": "too slow",
            }
        ],
    )
    todo.todo.start_item(slow["id"])
    with pytest.raises(Exception, match="timed out"):
        todo.todo.complete_item(slow["id"])
    shown = todo.todo.show_item(slow["id"])
    assert shown["results"]["c1"]["timed_out"] is True
    assert shown["status"] == "active"


def test_self_judgement_requires_a_rationale(todo: ToolsRoot) -> None:
    item = todo.todo.add_item("Review docs", kind="docs")
    todo.todo.start_item(item["id"])
    with pytest.raises(Exception, match="judgement rationale"):
        todo.todo.complete_item(item["id"])
    done = todo.todo.complete_item(item["id"], "checked the wording by reading it")
    assert done["status"] == "done"
    assert done["validated_by"] == "model"
    assert done["judgement"]["rationale"] == "checked the wording by reading it"


def test_single_active_block_unblock_and_cancel(todo: ToolsRoot) -> None:
    one = todo.todo.add_item("one")
    two = todo.todo.add_item("two")
    todo.todo.start_item(one["id"])
    with pytest.raises(Exception, match="already active"):
        todo.todo.start_item(two["id"])
    blocked = todo.todo.block_item(one["id"], "waiting on the owner")
    assert blocked["status"] == "blocked"
    assert blocked["blocked_reason"] == "waiting on the owner"
    assert blocked["active"] is False
    with pytest.raises(Exception, match="not the active item"):
        todo.todo.complete_item(one["id"])
    unblocked = todo.todo.unblock_item(one["id"])
    assert unblocked["status"] == "open"
    assert unblocked["frozen"] is True
    todo.todo.start_item(one["id"])
    cancelled = todo.todo.cancel_item(one["id"])
    assert cancelled["status"] == "cancelled"
    assert todo.todo.list_items()["active"] is None
    with pytest.raises(Exception, match="cannot be cancelled"):
        todo.todo.cancel_item(one["id"])
    cancelled_two = todo.todo.cancel_item(two["id"])
    assert cancelled_two["status"] == "cancelled"


def test_dependencies_refuse_unknown_self_and_cycles(todo: ToolsRoot) -> None:
    todo.todo.add_item("first")
    todo.todo.add_item("second", depends_on=["t1"])
    with pytest.raises(Exception, match="cycle"):
        todo.todo.update_item("t1", depends_on=["t2"])
    with pytest.raises(Exception, match="unknown dependency"):
        todo.todo.add_item("third", depends_on=["t9"])
    with pytest.raises(Exception, match="cannot depend on itself"):
        todo.todo.add_item("self", depends_on=["t3"])
    todo.todo.cancel_item("t1")
    assert todo.todo.show_item("t2")["blocked_by"] == ["t1"]


def test_update_before_start_and_after_start_freeze(todo: ToolsRoot) -> None:
    item = todo.todo.add_item("draft", kind="implement")
    updated = todo.todo.update_item(
        item["id"],
        title="final title",
        kind="test",
        description="what to prove",
        skills=["tui-design"],
        checks=[{"kind": "test", "command": "python3 -c 'import sys; sys.exit(0)'"}],
    )
    assert updated["title"] == "final title"
    assert updated["kind"] == "test"
    assert updated["skills"] == ["tui-design"]
    assert updated["revision"] == 2
    with pytest.raises(Exception, match="needs at least one field"):
        todo.todo.update_item(item["id"])
    todo.todo.start_item(item["id"])
    with pytest.raises(Exception, match="frozen after start"):
        todo.todo.update_item(item["id"], kind="docs")
    with pytest.raises(Exception, match="frozen after start"):
        todo.todo.update_item(item["id"], depends_on=[])
    renamed = todo.todo.update_item(item["id"], description="clarified")
    assert renamed["description"] == "clarified"
    assert renamed["frozen"] is True


def test_input_validation(todo: ToolsRoot) -> None:
    with pytest.raises(Exception, match="title"):
        todo.todo.add_item("   ")
    with pytest.raises(Exception, match="kind"):
        todo.todo.add_item("x", kind="Not A Slug")
    with pytest.raises(Exception, match="unknown keys"):
        todo.todo.add_item("x", checks=[{"command": "true", "extra": 1}])
    with pytest.raises(Exception, match="expect_exit"):
        todo.todo.add_item("x", checks=[{"command": "true", "expect_exit": 300}])
    with pytest.raises(Exception, match="timeout_s"):
        todo.todo.add_item("x", checks=[{"command": "true", "timeout_s": 99}])
    with pytest.raises(Exception, match="kind must be"):
        todo.todo.add_item("x", checks=[{"kind": "shell", "command": "true"}])
    with pytest.raises(Exception, match="non-empty string"):
        todo.todo.add_item("x", checks=[{"command": "  "}])
    with pytest.raises(Exception, match="skills"):
        todo.todo.add_item("x", skills="not-a-list")
    with pytest.raises(Exception, match="unknown todo item"):
        todo.todo.show_item("t99")


def test_session_isolation_and_corrupt_state(
    todo: ToolsRoot, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    todo.todo.add_item("session one")
    second = tmp_path / "s2"
    second.mkdir()
    monkeypatch.setenv("AUTOMATA_SESSION_DIR", str(second))
    assert todo.todo.list_items()["items"] == []
    todo.todo.add_item("session two")
    state = json.loads((second / "todo.json").read_text())
    assert [item["title"] for item in state["items"].values()] == ["session two"]
    (second / "todo.json").write_text('{"version": 99, "items": {}}')
    with pytest.raises(Exception, match="unsupported todo state version"):
        todo.todo.list_items()
    (second / "todo.json").write_text("{not json")
    with pytest.raises(Exception, match="not valid JSON"):
        todo.todo.list_items()


def test_bundled_root_fallback_discovers_tracked_todo(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    from automata_runtime.repl_tools import install

    monkeypatch.delenv("AUTOMATA_REPL_TOOLS", raising=False)
    monkeypatch.setenv("AUTOMATA_BUNDLED_TOOLS", str(PACKAGE.parent))
    monkeypatch.chdir(tmp_path)
    root = install()
    assert "todo" in root.namespaces
    assert callable(root.todo.add_item)
