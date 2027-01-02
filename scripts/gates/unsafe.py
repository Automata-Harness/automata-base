#!/usr/bin/env python3
r"""The unsafe census: the exemption is one crate, and no other source has code.

Two claims, and both are about the tree rather than about a grep:

1. exactly one crate declares `unsafe_code = "deny"` in its `Cargo.toml`, and
   that crate is `replen-sandbox-exec` - applying a landlock ruleset is syscalls,
   so it is the one place the workspace allows the keyword;
2. no other crate's Rust source uses `unsafe`.

The second claim is the one a plain `grep` gets wrong in the safe direction: a
keyword list such as `["async", "const", "unsafe", "mut"]` is a *string*, not a
block, and the word also appears in test fixtures that spell what they refuse.
The scanner therefore lexes the source far enough to blank the contents of
normal, byte and raw string literals - `"..."`, `b"..."`, `r#"..."#`,
`br##"..."##` and the C forms - while keeping every newline, so the line numbers
in a refusal are the line numbers a reader sees.

Comments are deliberately *not* blanked. A comment that spells `unsafe` is a
claim about the code next to it, and the census has always counted it; only a
string is a value the compiler stores rather than a declaration. That is also
why the scanner cannot be a regex: comments must stay, strings must go, and the
difference is lexical state.

The keyword is matched with `\\bunsafe\\b`, so `unsafe_code` and
`unsafe_impl` are not matches and `unsafe {`, `unsafe fn` and `unsafe impl` are.

Exit codes follow the gate convention: 0 clean, 1 a violation, 2 could not run
(no `crates/` directory, an unreadable crate manifest or source). A file the
scanner cannot read is not a clean file, so it is never 0.

The self-test is `scripts/gates/unsafe_test.py`: it drives a keyword string, a
raw string, a real block and a doc comment through this script, because a
scanner that only ever ran clean has not shown which direction it reads.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

CRATES = Path("crates")

# The one crate the workspace exempts, and the declaration that grants it.
EXEMPT_CRATE = "replen-sandbox-exec"
DENY = re.compile(r'^\s*unsafe_code\s*=\s*"deny"\s*(?:#.*)?$')

# `\b` keeps `unsafe_code` and `unsafe_impl` out; `unsafe {`, `unsafe fn` and
# `unsafe impl` remain matches.
STRAY = re.compile(r"\bunsafe\b")


def in_exempt_crate(path: Path) -> bool:
    """Whether `path` is a source file of the one exempt crate."""
    try:
        relative = path.relative_to(CRATES)
    except ValueError:
        return False
    return bool(relative.parts) and relative.parts[0] == EXEMPT_CRATE


def exempting_crates() -> tuple[list[Path], list[str]]:
    """Every crate manifest that declares the exemption, and unreadable ones.

    The declaration is read line by line instead of parsed as TOML so the
    fixture in `exit_codes_test.sh` - a deliberately small `[lints]` table -
    means the same thing here as it does to the shell check beside this script.
    """
    found: list[Path] = []
    unreadable: list[str] = []
    try:
        manifests = sorted(CRATES.glob("*/Cargo.toml"))
    except OSError as error:
        return [], [f"{CRATES}: {error}"]
    for path in manifests:
        try:
            text = path.read_text(encoding="utf-8")
        except (OSError, UnicodeDecodeError) as error:
            unreadable.append(f"{path}: {error}")
            continue
        if any(DENY.match(line) for line in text.splitlines()):
            found.append(path)
    return found, unreadable


def source_files() -> tuple[list[Path], list[str]]:
    """Every Rust source under `crates/`, and a listing error when there is one."""
    try:
        return sorted(CRATES.rglob("*.rs")), []
    except OSError as error:
        return [], [f"{CRATES}: {error}"]


def strays() -> tuple[list[tuple[Path, int, str]], list[str]]:
    """Every line outside the exempt crate that still spells `unsafe` as code."""
    found: list[tuple[Path, int, str]] = []
    unreadable: list[str] = []
    paths, problems = source_files()
    if problems:
        return [], problems
    for path in paths:
        if in_exempt_crate(path):
            continue
        try:
            text = path.read_text(encoding="utf-8")
        except (OSError, UnicodeDecodeError) as error:
            unreadable.append(f"{path}: {error}")
            continue
        neutral = neutralize(text)
        # Split on the newline only: `str.splitlines` also breaks on vertical
        # tab and U+2028, which are legal inside a Rust string and would make
        # the two sides different lengths. The neutralizer preserves `\n`, so
        # this split keeps the line numbers aligned by construction.
        original = text.split("\n")
        cleaned = neutral.split("\n")
        for number, (line, scanned) in enumerate(
            zip(original, cleaned, strict=True), start=1
        ):
            if STRAY.search(scanned):
                found.append((path, number, line.rstrip()))
    return found, unreadable


def neutralize(text: str) -> str:
    """Blank string literals, keep comments and newlines, preserve line count.

    The state machine is intentionally small. It knows the three comments Rust
    has (`//`, `/* */`, nested), the string forms the tree uses, and character
    literals because a `'"'` in one would otherwise open a string that never
    closes. Everything else is copied through, and the caller's regex does the
    actual `unsafe` match.
    """
    out: list[str] = []
    index = 0
    while index < len(text):
        if text.startswith("//", index):
            end = text.find("\n", index)
            if end == -1:
                end = len(text)
            out.append(text[index:end])
            index = end
            continue
        if text.startswith("/*", index):
            end = block_comment_end(text, index)
            out.append(text[index:end])
            index = end
            continue
        end = string_end(text, index)
        if end is not None:
            out.append(blank(text[index:end]))
            index = end
            continue
        end = char_literal_end(text, index)
        if end is not None:
            out.append(blank(text[index:end]))
            index = end
            continue
        out.append(text[index])
        index += 1
    return "".join(out)


def blank(literal: str) -> str:
    """Return `literal` with every non-newline character replaced by a space."""
    return "".join(char if char in "\r\n" else " " for char in literal)


def block_comment_end(text: str, start: int) -> int:
    """Return the index just past the block comment at `start`; `len` if unclosed."""
    depth = 0
    index = start
    while index < len(text):
        if text.startswith("/*", index):
            depth += 1
            index += 2
        elif text.startswith("*/", index):
            depth -= 1
            index += 2
            if depth == 0:
                return index
        else:
            index += 1
    return len(text)


def string_end(text: str, index: int) -> int | None:
    """Return the index just past the string at `index`, when one starts there."""
    if text[index] == '"':
        return normal_string_end(text, index + 1)
    if text.startswith('b"', index) or text.startswith('c"', index):
        return normal_string_end(text, index + 2)
    if text.startswith("br", index) or text.startswith("cr", index):
        return raw_string_end(text, index + 2)
    if text[index] == "r":
        return raw_string_end(text, index + 1)
    return None


def normal_string_end(text: str, index: int) -> int:
    """Return the index just past a normal string whose body starts at `index`."""
    while index < len(text):
        char = text[index]
        if char == "\\":
            index += 2
            continue
        if char == '"':
            return index + 1
        index += 1
    return len(text)


def raw_string_end(text: str, index: int) -> int | None:
    """Return the index just past a raw string at `index`, when one starts there."""
    hashes = 0
    while index < len(text) and text[index] == "#":
        hashes += 1
        index += 1
    if index >= len(text) or text[index] != '"':
        return None
    closing = '"' + "#" * hashes
    end = text.find(closing, index + 1)
    return len(text) if end == -1 else end + len(closing)


def char_literal_end(text: str, index: int) -> int | None:
    """Return the index just past the character literal at `index`, if one starts.

    A lifetime (`'a`, `'static`) is not a literal and returns `None`; a `'"'`
    is a literal and is skipped, so the double quote inside it cannot open a
    string that swallows the rest of the file.
    """
    quote = index
    if text.startswith("b'", index):
        quote = index + 1
    elif text[index] != "'":
        return None
    if quote + 1 >= len(text):
        return None
    body = quote + 1
    if text[body] == "\\":
        end = escaped_char_end(text, body + 1)
        if end is None:
            return None
    else:
        end = body + 1
    if end < len(text) and text[end] == "'":
        return end + 1
    return None


def escaped_char_end(text: str, index: int) -> int | None:
    """Return the index just past the escape body that starts at `index`."""
    if index >= len(text):
        return None
    char = text[index]
    if char == "x":
        end = index + 3
    elif char == "u":
        close = text.find("}", index)
        if close == -1:
            return None
        end = close + 1
    else:
        end = index + 1
    return end if end < len(text) else None


def main() -> int:
    """Check the unsafe census; return the gate's exit code."""
    if not CRATES.is_dir():
        print(
            f"unsafe: no {CRATES}/ directory; run this from the repository root",
            file=sys.stderr,
        )
        return 2

    exempt, unreadable = exempting_crates()
    if unreadable:
        for problem in unreadable:
            print(f"unsafe: cannot read {problem}", file=sys.stderr)
        return 2
    if len(exempt) != 1:
        print(
            'expected exactly 1 crate declaring unsafe_code = "deny", '
            f"found {len(exempt)}",
            file=sys.stderr,
        )
        for path in exempt:
            print(f"  {path}", file=sys.stderr)
        return 1
    if exempt[0].parent.name != EXEMPT_CRATE:
        print(
            f"the unsafe exemption is not {EXEMPT_CRATE}: {exempt[0]}",
            file=sys.stderr,
        )
        return 1

    found, unreadable = strays()
    if unreadable:
        for problem in unreadable:
            print(f"unsafe: cannot read {problem}", file=sys.stderr)
        return 2
    if found:
        print(f"unsafe code outside {EXEMPT_CRATE}:", file=sys.stderr)
        for path, number, line in found:
            print(f"{path}:{number}: {line}")
        return 1

    print(f"ok: no unsafe outside {EXEMPT_CRATE}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
