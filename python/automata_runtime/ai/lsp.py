"""The language-server tools: the names the REPL exposes.

The Rust implementation is ``automata_lsp`` (the absorbed ``lsp-mcp``): a registry of
servers, one session per workspace, language and server, and a capability table
declared in ``crates/automata-lsp/src/tools.rs``. Every function here is one call to
that capability through the bridge, with the same name and the same parameters.
``ai.lsp.<name>`` also reaches the capability through the dynamic namespace;
this module is the typed, documented form, and ``automata_runtime.ai.install`` binds
it as ``ai.lsp``. ``crates/automata-lsp/tests/python_surface.rs`` imports the module
through the runtime and checks the binding, so the typed surface cannot quietly
fall back to ``_Dynamic``.

Three rules the Rust surface enforces and this one must not weaken:

* **The language is named.** No function looks at a file's extension. A guessed
  backend answers a question nobody asked, so ``language`` is a required
  argument and a missing one is ``tool.invalid_argument`` naming it.

* **Positions are 1-based.** ``line`` and ``character`` start at 1, as they do
  in the editor and in ``lsp-mcp``. The conversion to LSP's zero-based offsets
  happens once, in the Rust session, and never in this module.

* **A missing server is typed.** With no configuration the probe picks the
  installed server whose root marker is present and reports every candidate that
  lost. When nothing is usable the call raises with ``lsp-no-server`` in
  ``details.lsp_code`` and every candidate in ``details.lsp.candidates``; a
  proposal whose command is absent raises ``lsp-missing-tool``. Neither is an
  empty list, because an empty list reads as "no such symbol".

``server_status`` is the diagnostic call: it answers the registry, the chosen
server per language with its layer, every candidate that lost, the recorded
proposals and their source, and the live sessions. It starts no server.

Every request-bearing call - definition, references, implementation, hover,
symbols, diagnostics, code_actions, rename, call_hierarchy - takes
``background=True`` and returns a job handle instead of the value. The job runs
the same server request on the host; a later cell calls ``wait()`` on the handle
and receives the value. ``server_status`` does not: it starts no server and
answers in the cell, so it stays a foreground call.
"""

from __future__ import annotations

from automata_runtime.ai._bridge import call as _call

__all__ = [
    "call_hierarchy",
    "code_actions",
    "definition",
    "diagnostics",
    "hover",
    "implementation",
    "references",
    "rename",
    "server_status",
    "symbols",
]


def definition(  # noqa: PLR0913 - the capability's arguments plus the call option
    file: str,
    line: int,
    character: int,
    language: str,
    server: str = "",
    *,
    background: bool = False,
) -> dict[str, object]:
    """Find the definition of the symbol at a 1-based position.

    ``file`` is relative to the workspace or absolute; ``language`` is the LSP
    language id; ``server`` names the alternative when a language has more than
    one configured server, and an empty string means the default. The answer's
    ``locations`` carry a ``path`` and a 1-based range. A server that fails to
    start falls through to the next candidate and the answer's ``fallbacks``
    says so.
    """
    return _call(
        "lsp.definition",
        {
            "file": file,
            "line": line,
            "character": character,
            "language": language,
            "server": server,
        },
        background=background,
    )


def references(  # noqa: PLR0913 - the capability's arguments plus the call option
    file: str,
    line: int,
    character: int,
    language: str,
    server: str = "",
    *,
    background: bool = False,
) -> dict[str, object]:
    """Find the references to the symbol at a 1-based position.

    The position must be on the identifier. The declaration is included; an
    empty ``locations`` list is a successful answer, not a refusal.
    """
    return _call(
        "lsp.references",
        {
            "file": file,
            "line": line,
            "character": character,
            "language": language,
            "server": server,
        },
        background=background,
    )


def implementation(  # noqa: PLR0913 - the capability's arguments plus the call option
    file: str,
    line: int,
    character: int,
    language: str,
    server: str = "",
    *,
    background: bool = False,
) -> dict[str, object]:
    """Find the implementations of the symbol at a 1-based position."""
    return _call(
        "lsp.implementation",
        {
            "file": file,
            "line": line,
            "character": character,
            "language": language,
            "server": server,
        },
        background=background,
    )


def hover(  # noqa: PLR0913 - the capability's arguments plus the call option
    file: str,
    line: int,
    character: int,
    language: str,
    server: str = "",
    *,
    background: bool = False,
) -> dict[str, object]:
    """Read the hover text at a 1-based position.

    ``contents`` is the server's own payload (markdown, plaintext or an array of
    them); ``range`` is the token's 1-based range. A position with no token is a
    successful answer with empty contents.
    """
    return _call(
        "lsp.hover",
        {
            "file": file,
            "line": line,
            "character": character,
            "language": language,
            "server": server,
        },
        background=background,
    )


def symbols(
    file: str, language: str, server: str = "", *, background: bool = False
) -> dict[str, object]:
    """List a file's symbols, recursively.

    Each symbol carries ``name``, ``kind``, ``detail``, its 1-based ``range`` and
    ``selection_range``, and its ``children``. A file the server has not indexed
    answers an empty list.
    """
    return _call(
        "lsp.symbols",
        {"file": file, "language": language, "server": server},
        background=background,
    )


def diagnostics(
    file: str, language: str, server: str = "", *, background: bool = False
) -> dict[str, object]:
    """Read the diagnostics a server has published for a file.

    Diagnostics are notifications, so the call waits on the server's publication
    for the settle window. ``settled`` is false when the window closed without
    one; an unsettled empty ``diagnostics`` list must not be read as a clean
    file. ``cached`` says the answer came from an earlier publication because the
    file did not move.
    """
    return _call(
        "lsp.diagnostics",
        {"file": file, "language": language, "server": server},
        background=background,
    )


def code_actions(  # noqa: PLR0913 - the capability's arguments plus the call option
    file: str,
    line: int,
    character: int,
    language: str,
    server: str = "",
    *,
    background: bool = False,
) -> dict[str, object]:
    """List the code actions a server offers at a 1-based position.

    Each action carries a title, a kind, whether it is preferred, an optional
    command, and the edit it would make. The edit's ranges are 1-based and
    nothing is applied; this surface never writes a file.
    """
    return _call(
        "lsp.code_actions",
        {
            "file": file,
            "line": line,
            "character": character,
            "language": language,
            "server": server,
        },
        background=background,
    )


def rename(  # noqa: PLR0913 - the capability's six arguments, one each
    file: str,
    line: int,
    character: int,
    new_name: str,
    language: str,
    *,
    server: str = "",
    background: bool = False,
) -> dict[str, object]:
    """Plan a rename at a 1-based position; nothing is written.

    The answer's ``edit`` names each file and its text edits, every range
    1-based. Applying it is the caller's write, with the caller's policy.
    """
    return _call(
        "lsp.rename",
        {
            "file": file,
            "line": line,
            "character": character,
            "new_name": new_name,
            "language": language,
            "server": server,
        },
        background=background,
    )


def call_hierarchy(  # noqa: PLR0913 - the capability's six arguments, one each
    file: str,
    line: int,
    character: int,
    language: str,
    direction: str = "incoming",
    *,
    server: str = "",
    background: bool = False,
) -> dict[str, object]:
    """List incoming or outgoing calls at a 1-based position.

    ``direction`` is ``incoming`` (callers) or ``outgoing`` (callees). Each item
    names the related symbol, its file, its 1-based range, and the ``from_ranges``
    the edge carries.
    """
    return _call(
        "lsp.call_hierarchy",
        {
            "file": file,
            "line": line,
            "character": character,
            "language": language,
            "direction": direction,
            "server": server,
        },
        background=background,
    )


def server_status(language: str = "") -> dict[str, object]:
    """Report the registry and why each language got the server it got.

    Answers the registry's three layers, the selection per language with the
    chosen entry's layer and reason, every candidate that lost, the recorded
    proposals with their source and state, and the live sessions. ``language``
    limits the selection report to one id and empty means every language. It
    starts no server.
    """
    return _call("lsp.server_status", {"language": language})
