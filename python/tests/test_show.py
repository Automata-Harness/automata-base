"""The `show` API: typed display/context facts from a cell, and its refusals."""

from __future__ import annotations

from typing import TYPE_CHECKING

from replen_runtime.show import ContextOptions, show

if TYPE_CHECKING:
    from driver import RuntimeProcess


def test_show_and_context_options_document_their_contract() -> None:
    doc = show.__doc__ or ""
    assert "show(value, *, kind=None, to=Target.USER, context=None)" in doc
    assert "16,384" in doc
    assert "ContextOptions" in doc
    assert "list[str]" in doc
    options = ContextOptions.__doc__ or ""
    assert "keep" in options
    assert "evict" in options.lower()


def test_show_is_bound_and_plain_text_emits_one_show_fact(
    runtime: RuntimeProcess,
) -> None:
    done = runtime.execute("show('hello')")
    assert done["status"] == "ok", done
    assert len(runtime.displays) == 1, runtime.displays
    frame = runtime.displays[0]
    assert frame["kind"] == "show"
    assert frame["data"] == {
        "kind": "markdown",
        "value": "hello",
        "fallback": "hello",
        "targets": ["user"],
    }


def test_string_kinds_are_inert_and_carry_a_fallback(runtime: RuntimeProcess) -> None:
    cases = {
        "plain": "note",
        "markdown": "markdown",
        "latex": "latex",
        "code": "code",
    }
    for requested in cases:
        done = runtime.execute(f"show('x = 1', kind={requested!r})")
        assert done["status"] == "ok", (requested, done)
        data = runtime.displays[0]["data"]
        assert data["kind"] == requested
        assert data["value"] == "x = 1"
        assert data["fallback"] == "x = 1"
    done = runtime.execute("show(['one', 'two'], kind='log')")
    assert done["status"] == "ok", done
    assert runtime.displays[0]["data"]["kind"] == "log"
    assert runtime.displays[0]["data"]["value"] == {"lines": ["one", "two"]}
    done = runtime.execute("show({'ok': True, 'n': 2}, kind='json')")
    assert done["status"] == "ok", done
    assert runtime.displays[0]["data"]["value"] == {"ok": True, "n": 2}


def test_dicts_and_string_lists_infer_json_and_log(runtime: RuntimeProcess) -> None:
    done = runtime.execute("show({'ok': True, 'n': 2})")
    assert done["status"] == "ok", done
    assert runtime.displays[0]["data"]["kind"] == "json"
    assert runtime.displays[0]["data"]["value"] == {"ok": True, "n": 2}
    done = runtime.execute("show(['one', 'two'])")
    assert done["status"] == "ok", done
    assert runtime.displays[-1]["data"]["kind"] == "log"
    assert runtime.displays[-1]["data"]["value"] == {"lines": ["one", "two"]}


def test_structured_values_are_typed_and_emit_canonical_facts(
    runtime: RuntimeProcess,
) -> None:
    done = runtime.execute(
        "show(Diff('src/lib.rs', [{'line': 3, 'removed': ['a'], 'added': ['b']}]))"
    )
    assert done["status"] == "ok", done
    data = runtime.displays[0]["data"]
    assert data["kind"] == "diff"
    assert data["value"] == {
        "path": "src/lib.rs",
        "hunks": [{"line": 3, "removed": ["a"], "added": ["b"]}],
    }
    assert "src/lib.rs" in data["fallback"]

    done = runtime.execute("show(Table([['P1', 'open']], headers=['item', 'state']))")
    assert done["status"] == "ok", done
    data = runtime.displays[0]["data"]
    assert data["kind"] == "table"
    assert data["value"] == {
        "headers": ["item", "state"],
        "rows": [["P1", "open"]],
    }
    assert "P1" in data["fallback"]

    done = runtime.execute(
        "show(Tree('src', [{'path': 'a.rs', 'status': 'M'}, {'path': 'b.rs', 'dir': True}]))"
    )
    assert done["status"] == "ok", done
    data = runtime.displays[0]["data"]
    assert data["kind"] == "tree"
    assert data["value"]["root"] == "src"
    assert "a.rs" in data["fallback"]


def test_targets_and_context_options_are_recorded_only_when_requested(
    runtime: RuntimeProcess,
) -> None:
    done = runtime.execute(
        "show('value', to=Target.BOTH, context=ContextOptions(label='state', keep=True))"
    )
    assert done["status"] == "ok", done
    data = runtime.displays[0]["data"]
    assert data["targets"] == ["user", "context"]
    assert data["context"] == {"label": "state", "keep": True}
    handle = runtime.execute("show('x', to=Target.CONTEXT)")
    assert handle["status"] == "ok", handle
    data = runtime.displays[0]["data"]
    assert data["targets"] == ["context"]
    assert data["context"] == {"label": "show", "keep": False}


def test_context_options_without_context_target_is_refused(
    runtime: RuntimeProcess,
) -> None:
    done = runtime.execute("show('x', context=ContextOptions(label='state'))")
    assert done["status"] == "error", done
    assert "tool.invalid_argument" in done["error"]["message"], done["error"]
    assert runtime.displays == []


def test_unknown_and_active_kinds_are_refused(runtime: RuntimeProcess) -> None:
    for code in (
        "show('x', kind='wgsl')",
        "show('x', kind='html')",
        "show('x', kind='image')",
        "show(7)",
        "show(Diff('a'), kind='markdown')",
        "show('x', to=Target.USER | 8)",
    ):
        done = runtime.execute(code)
        assert done["status"] == "error", (code, done)
        assert "tool.invalid_argument" in done["error"]["message"], (
            code,
            done["error"],
        )
        assert runtime.displays == [], (code, runtime.displays)


def test_oversized_show_is_refused_never_clipped(runtime: RuntimeProcess) -> None:
    done = runtime.execute("show('x' * 40000)")
    assert done["status"] == "error", done
    assert "cap" in done["error"]["message"], done["error"]
    assert runtime.displays == []


def test_show_is_a_runtime_binding_and_print_stays_denied(
    runtime: RuntimeProcess,
) -> None:
    assert runtime.execute("show.__name__")["result"] == "'show'"
    for name in ("show", "Target", "ContextOptions", "Diff", "Table", "Tree"):
        assert runtime.execute(f"type({name}).__name__")["status"] == "ok", name
    done = runtime.execute("print('x')")
    assert done["status"] == "error"
    assert "show" in done["error"]["message"] or "ui" in done["error"]["message"]


def test_tests_kind_validates_shape_and_builds_summary(runtime: RuntimeProcess) -> None:
    done = runtime.execute(
        "show({'passed': 12, 'failed': 1, 'skipped': 2, 'duration_ms': 1400,"
        " 'cases': [{'name': 'test_parser', 'state': 'failed',"
        " 'duration_ms': 20, 'message': 'expected 2'}]}, kind='tests')"
    )
    assert done["status"] == "ok", done
    data = runtime.displays[0]["data"]
    assert data["kind"] == "tests"
    assert data["value"] == {
        "passed": 12,
        "failed": 1,
        "skipped": 2,
        "total": 15,
        "duration_ms": 1400,
        "cases": [
            {
                "name": "test_parser",
                "state": "failed",
                "duration_ms": 20,
                "message": "expected 2",
            }
        ],
    }
    assert "12 passed, 1 failed, 2 skipped" in data["fallback"]
    assert "failed: test_parser" in data["fallback"]
    for code in (
        "show({'passed': 1}, kind='tests')",
        "show({'passed': -1, 'failed': 0}, kind='tests')",
        "show({'passed': 1, 'failed': 0, 'extra': 2}, kind='tests')",
        "show({'passed': 1, 'failed': 0, 'cases': [{'name': 'x', 'state': 'bogus'}]}, kind='tests')",
    ):
        refused = runtime.execute(code)
        assert refused["status"] == "error", (code, refused)
        assert "tool.invalid_argument" in refused["error"]["message"], (code, refused)


def test_github_kind_validates_shape_and_builds_fallback(
    runtime: RuntimeProcess,
) -> None:
    done = runtime.execute(
        "show({'kind': 'pull_request', 'number': 42, 'title': 'Fix parser',"
        " 'state': 'open', 'author': 'fluffy', 'draft': True,"
        " 'labels': ['bug'], 'checks': {'passed': 3, 'failed': 0, 'pending': 1},"
        " 'url': 'https://example.invalid/pr/42', 'summary': 'Fixes the split'},"
        " kind='github')"
    )
    assert done["status"] == "ok", done
    data = runtime.displays[0]["data"]
    assert data["kind"] == "github"
    assert data["value"]["number"] == 42
    assert data["value"]["checks"] == {"passed": 3, "failed": 0, "pending": 1}
    assert "PR #42 [open] Fix parser" in data["fallback"]
    assert "draft" in data["fallback"]
    for code in (
        "show({'kind': 'issue', 'number': 0, 'title': 'x', 'state': 'open'}, kind='github')",
        "show({'kind': 'commit', 'number': 1, 'title': 'x', 'state': 'open'}, kind='github')",
        (
            "show({'kind': 'issue', 'number': 1, 'title': 'x', 'state': 'open',"
            " 'checks': {'passed': 1}}, kind='github')"
        ),
        (
            "show({'kind': 'issue', 'number': 1, 'title': 'x', 'state': 'open',"
            " 'unknown': 1}, kind='github')"
        ),
    ):
        refused = runtime.execute(code)
        assert refused["status"] == "error", (code, refused)
        assert "tool.invalid_argument" in refused["error"]["message"], (code, refused)
