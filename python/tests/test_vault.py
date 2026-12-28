"""The vault surface: its names, its route, and the bytes its writer emits.

``python/automata_runtime/ai/vault.py`` declares the nine annotation tools over the
``vault.*`` capabilities. The first useful thing a test can do is import it and
pin the shape: a syntax error, a name removed from ``__all__``, a renamed
parameter, or a body that computed something locally instead of calling the
bridge is red here. ``test_ai_bridge.py`` parses the package without importing
it and refuses a public function whose body is anything but one bridge call;
this is the import the parser cannot perform, and the frame is asserted against
a real runtime in ``test_ai_bridge.py``.

The second thing is the one the first round of V4.4 got wrong. The Rust writer
decides how to spell a frontmatter scalar, and a hand-written reader in the Rust
test re-implemented the same rules instead of parsing them: it shared the
writer's `char::is_control` blind spot, so it accepted `U+FFFF` and the suite
stayed green while the emitted note was unreadable to Obsidian. The fixtures
under ``fixtures/`` are the exact bytes ``automata_vault::tools`` emits, held there by
``tools_frontmatter_update_emits_the_checked_in_yaml_round_trip`` in
``crates/automata-vault/src/tools.rs``. This test parses them with PyYAML, which
shares no assumption with either side.
"""

from __future__ import annotations

import importlib
import inspect
from pathlib import Path

import pytest
import yaml

MODULE = "automata_runtime.ai.vault"

FIXTURES = Path(__file__).parent / "fixtures"

#: What the emitted frontmatter must parse to, key for key. Every value is the
#: string the caller set; a reader that gives a boolean, a number, a date or a
#: null back for one of them has changed the type the write was asked to keep.
EMITTED = {
    "title": "New",
    "summary": "one\ntwo\n",
    "tags": ["a", "b"],
    "indicator": "- x",
    "quote": "'x",
    "question": "? x",
    "colon": ": x",
    "padded": "  x",
    "hash": "a#b",
    "empty": "",
    "yes_word": "yes",
    "no_word": "no",
    "on_word": "on",
    "off_word": "off",
    "y_word": "y",
    "n_word": "n",
    "true_word": "true",
    "false_word": "FALSE",
    "null_word": "null",
    "tilde": "~",
    "date": "2024-01-01",
    "padded_number": "012",
    "hex": "0x1f",
    "float": "1.5",
    "octal": "0o17",
    "binary": "0b101",
    "plain": "plain text",
    "slash": "a/b",
    "dot": "a.b",
    "underscore": "__",
    "parens": "(a)",
}

#: Every exported callable and the parameters its docstring promises.
SIGNATURES = {
    "note_read": ["path"],
    "note_create": ["path", "source", "session"],
    "note_update": ["path", "hash", "source"],
    "section_update": ["path", "hash", "section", "body"],
    "frontmatter_update": ["path", "hash", "keys"],
    "note_link": ["path", "hash", "target"],
    "note_unlink": ["path", "hash", "target"],
    "note_move": ["path", "hash", "to"],
    "note_delete": ["path", "hash"],
}

CONSTANTS = {
    "STALE_STATE": "state.conflict",
    "VAULT_WRITE": "vault.write",
}


def test_the_module_imports_and_exports_exactly_the_declared_surface() -> None:
    """An import is the one check the AST parser in the bridge test cannot do."""
    module = importlib.import_module(MODULE)
    assert sorted(module.__all__) == sorted([*CONSTANTS, *SIGNATURES])
    for name in module.__all__:
        assert hasattr(module, name), f"`{name}` is exported and does not exist"
    for name, value in CONSTANTS.items():
        assert getattr(module, name) == value


#: One argument object per tool, in the shape the capability schema names.
SAMPLES = {
    "note_read": {"path": "public/a.md"},
    "note_create": {
        "path": "public/a.md",
        "source": "---\ntitle: A\n---\nbody\n",
        "session": "sess-1",
    },
    "note_update": {
        "path": "public/a.md",
        "hash": "0123456789abcdef",
        "source": "new bytes\n",
    },
    "section_update": {
        "path": "public/a.md",
        "hash": "0123456789abcdef",
        "section": "public/a.md#body",
        "body": "new body",
    },
    "frontmatter_update": {
        "path": "public/a.md",
        "hash": "0123456789abcdef",
        "keys": {"title": "B"},
    },
    "note_link": {
        "path": "public/a.md",
        "hash": "0123456789abcdef",
        "target": "other",
    },
    "note_unlink": {
        "path": "public/a.md",
        "hash": "0123456789abcdef",
        "target": "other",
    },
    "note_move": {
        "path": "public/a.md",
        "hash": "0123456789abcdef",
        "to": "internal/a.md",
    },
    "note_delete": {"path": "public/a.md", "hash": "0123456789abcdef"},
}


def test_install_binds_the_hand_written_module_as_the_vault_namespace() -> None:
    """``ai.vault`` is the typed module, not the dynamic fallback.

    ``install`` binds every generated namespace from ``_stubs``; the vault
    surface is hand-written because its store is per workspace. The identity
    assertion is the one that distinguishes the two: an unbound namespace would
    resolve ``note_read`` to ``_Dynamic``, which reaches the same capability
    but carries no signature and no docstring for ``help()``.
    """
    module = importlib.import_module(MODULE)
    package = importlib.import_module("automata_runtime.ai")
    root = package.install()
    assert root.vault.__name__ == "ai.vault"
    assert root.vault.__doc__ == module.__doc__
    assert root.vault.__all__ == module.__all__
    assert root.vault.note_read is module.note_read
    for name in module.__all__:
        assert getattr(root.vault, name) == getattr(module, name), name


@pytest.mark.parametrize("name", sorted(SIGNATURES))
def test_each_tool_has_the_documented_signature_and_reaches_its_capability(
    monkeypatch: pytest.MonkeyPatch, name: str
) -> None:
    """The names, the arity, and the one frame each function writes.

    ``_call`` is replaced, not the bridge: the assertion is that the function
    reaches the bridge with the capability name ``vault.<name>`` and exactly the
    arguments its signature promises. ``test_ai_bridge.py`` proves the other
    half - that the frame the bridge receives is the documented shape - through
    a real runtime.
    """
    module = importlib.import_module(MODULE)
    function = getattr(module, name)
    assert callable(function)
    assert list(inspect.signature(function).parameters) == SIGNATURES[name]
    assert function.__doc__, f"`{name}` has no docstring"

    calls: list[tuple[str, dict[str, object]]] = []

    def fake(capability: str, arguments: dict[str, object]) -> dict[str, object]:
        calls.append((capability, arguments))
        return {"path": "public/a.md", "source": "", "hash": "0"}

    monkeypatch.setattr(module, "_call", fake)
    assert function(**SAMPLES[name]) == {
        "path": "public/a.md",
        "source": "",
        "hash": "0",
    }
    assert calls == [(f"vault.{name}", SAMPLES[name])]


def frontmatter_of(source: str) -> str:
    """Return the text between the fences, with its line endings untouched.

    The CRLF fixture's carriage returns are part of what is being tested, so
    this never goes through a ``Path.read_text`` that translates them.
    """
    lines = source.splitlines(keepends=True)
    assert lines, f"not a note: {source!r}"
    assert lines[0].strip() == "---", f"not a note: {source!r}"
    for index, line in enumerate(lines[1:], start=1):
        if line.strip() == "---":
            return "".join(lines[1:index])
    raise AssertionError(f"the frontmatter block is not closed: {source!r}")


def test_the_emitted_frontmatter_round_trips_through_a_real_yaml_parser() -> None:
    """The bytes the Rust writer emits, read by the parser Obsidian behaves like."""
    source = (FIXTURES / "emitted_frontmatter.md").read_bytes().decode("utf-8")
    assert yaml.safe_load(frontmatter_of(source)) == EMITTED


def test_the_emitted_crlf_frontmatter_round_trips_through_a_real_yaml_parser() -> None:
    """A CRLF note is a note: the parser reads it, and the bytes stay CRLF."""
    source = (FIXTURES / "emitted_frontmatter_crlf.md").read_bytes().decode("utf-8")
    assert "\r\n" in source
    assert yaml.safe_load(frontmatter_of(source)) == {
        "title": "New",
        "status": "draft",
    }


@pytest.mark.parametrize("character", ["\ufffe", "\uffff"])
def test_the_noncharacters_the_writer_refuses_are_unreadable_to_yaml(
    character: str,
) -> None:
    """The refusal in ``scalar_text`` is not caution: this is what it prevents.

    PyYAML raises on the whole document, not on the one scalar, so a note that
    carried this line would be unreadable in the editor the user has open. The
    writer's side of the pair is
    ``tools_frontmatter_update_refuses_a_value_it_cannot_write``, which names
    both characters.
    """
    # PyYAML ships no py.typed, so ty cannot see the reader submodule it loads.
    with pytest.raises(yaml.reader.ReaderError):  # ty: ignore[possibly-missing-submodule] - third-party untyped submodule
        yaml.safe_load(f'title: "a{character}b"')
