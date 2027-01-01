#!/usr/bin/env python3
"""Every test fixture is built under `/tmp/opencode`, and the count proves it.

`/tmp` here is a 16 GiB quota'd tmpfs and it has filled once already, from a
silent leak: a hundred runs of a suite that made a fixture per test and never
removed it left four and a half thousand directories behind, and the session
died with `EDQUOT` on an unrelated write. Nothing reported it, because nothing
was told.

The rule that fixes it is `replen_testkit::tempdir`: one function resolves the
fixture root - `REPLEN_TEST_TMPDIR`, or the host's temporary directory joined with
`opencode` - and every crate uses it. The rule was written down before the leak
and it did not hold, because a document is not a checker. This is the checker.

Three assertions, and each can fail:

1. the process temporary directory is constructed exactly once in the tree, in
   the helper, so a new `std::env::temp_dir()` anywhere else is red. The count
   is asserted rather than the absence: "exactly one, in the helper" also
   catches the helper being copied or inlined, which a plain grep for strays
   would not;
2. that one use joins a subdirectory onto it. A helper that returned the
   temporary directory itself would satisfy the count and defeat the rule;
3. a fixture this tree writes and then makes executable is either installed
   through `replen_testkit::executable::install` or classified below, by site, as
   something nothing executes. That is the `ETXTBSY` shape: `std::fs::write`
   holds a write descriptor on the inode while a sibling test thread's `fork`
   duplicates it, and Linux refuses `execve` on a file any process holds open
   for writing. The check is a classification, not a proof - it flags a
   function that writes a path and chmods the same path executable, so a new
   launcher is red until someone decides which it is. The remedy's own
   `.source` file is a different path from the destination, which is why the
   installer passes without an entry.

   The classification is keyed by the site: the file, the function, and the
   executable paths that function chmods, each with the number of sites that
   target it. The file alone was the first version of this check, and it
   exempted every launcher in the seven files it named: a new, genuinely exec'd
   launcher added to any of them passed, and the check printed `all
   classified` while it did. The function alone was the second, and it left a
   narrower version of the same hole: a second launcher added inside an
   already-classified function passed, and `write_exec`'s reason, which names
   the two files it writes, would have been false while the check stayed
   green. So an entry names the paths as well as the function, and the entry
   and the code have to agree in both directions: a classified function that
   chmods a path its entry does not name is red, a function that chmods one of
   those paths at a second site is red, and an entry that names a path the
   function no longer chmods is red too.

   Four shapes are not seen, and are stated rather than left to be found. A
   file that funnels the write and the chmod through helpers, so neither call
   sits in the function that decides - `crates/replen-orchestrator/tests/policy/
   golden.rs` is that shape today, and nothing executes what it writes. A mode
   that is neither an octal literal nor a `const` item in the same file. A
   helper that takes the path as a parameter - `write_exec` is one - which is
   classified once for the parameter, so a new *caller* handing it a third file
   is not seen; what is seen is a second write inside the helper. And a file
   made executable by `OpenOptions::mode` at creation rather than chmodded
   afterwards, which is a write with no chmod to pair it with.

   What it does see is three write shapes - `fs::write`, `File::create`, and an
   `OpenOptions` chain that asks for `write(true)`, `append(true)` or
   `create(true)` - paired with a mode that is an octal literal or a `const`
   item in the same file. The second and third write shapes and the const were
   added because the first version of the check missed them: a launcher written
   by `File::create` plus `write_all` plus `set_mode(0o755)` plus an exec, and
   one whose mode is a `const` in the file, were each a merge gate waiting to
   happen.

The match is on `env::temp_dir` without the parentheses, so the function
reference form - `map_or_else(std::env::temp_dir, ..)`, which is how the
`replen-index` fixture reached `/tmp` and how the first survey missed it - is
caught too.

The needle is the constructor, not the scratch name: a fixture that hardcodes
`/tmp/opencode` is not a second call and passes this check. That is deliberate.
The scratch directory is the approved place, so naming it is not a leak; what
this check counts is the one call whose result could land anywhere, and a
search for the string `/tmp` would red on the approval itself.

Prose is not exempt: a comment that spells the call out is a second occurrence
here, so the documentation says "the process temporary directory" instead. That
is deliberate. A checker that has to parse comments to decide what is code is a
checker with a second, weaker rule inside it.

Exit codes follow the gate convention: 0 clean, 1 a violation, 2 could not run.
"""

from __future__ import annotations

import re
import sys
from collections import Counter
from pathlib import Path
from typing import NamedTuple

# `env::temp_dir` and not `env::temp_dir()`: the function reference is the same
# defect and the parenthesised form misses it.
NEEDLE = re.compile(r"\benv::temp_dir\b")

# The one file allowed to name it, and the one occurrence it may have.
HELPER = Path("crates/replen-testkit/src/tempdir.rs")
EXPECTED = 1

CRATES = Path("crates")


class Exempt(NamedTuple):
    """One classified site: the executable paths it chmods, and why that is safe.

    `sites` is a tuple of `(path expression, number of chmod sites)`, sorted, so
    an entry is the function's executable footprint written out. It is compared
    against what the function does now, which is why a second launcher in a
    classified function cannot hide behind the entry that already names the
    function.
    """

    sites: tuple[tuple[str, int], ...]
    reason: str


# A path this tree writes and then chmods executable, in a function nothing
# executes. The key is the site - the file, the function, and the executable
# paths that function chmods with the number of sites that target each - and
# neither the file nor the function alone: a new launcher in a classified file
# is a new function, a new launcher in a classified function is a new path, and
# either is red until it is named here. Every entry is a decision someone made
# about one call site, and the reason is what makes it reviewable; an entry that
# names a path the function no longer chmods is red too, so the list cannot rot
# into a blanket exemption.
NOT_EXECUTED: dict[tuple[Path, str], Exempt] = {
    (Path("crates/replen-daemon/src/turn.rs"), "write_exec"): Exempt(
        (("path", 1),),
        "the two files it still writes are passed as arguments - the message "
        "checker to `python3 <path>`, the gate to `bash <path>` - so neither "
        "is exec'd; the one the proof's host runs directly, `vacuous.sh`, is "
        "installed through the helper beside them",
    ),
    (
        Path("crates/replen-kernel/tests/kernel_process.rs"),
        "plant_workspace_interpreter",
    ): Exempt(
        (("planted", 1),),
        "the planted python3 is a PATH candidate the test asserts is refused "
        "before it runs, so nothing executes it",
    ),
    (
        Path("crates/replen-kernel/tests/kernel_process.rs"),
        "an_empty_path_entry_is_resolved_in_the_child_s_directory",
    ): Exempt(
        (("planted", 1),),
        "the planted python3 is a PATH candidate the test asserts is refused "
        "before it runs, so nothing executes it",
    ),
    (
        Path("crates/replen-lsp/src/registry.rs"),
        "the_probe_asks_whether_the_command_is_executable",
    ): Exempt(
        (('bin.join("server")', 1),),
        "the mode is the subject: command_on_path stats the file, and no test runs it",
    ),
    (Path("crates/replen-lsp/tests/evidence.rs"), "report_probe"): Exempt(
        (("server", 1),),
        "the stub is probed and the request is refused before any spawn",
    ),
    (
        Path("crates/replen-lsp/tests/fixture.rs"),
        "with_no_configuration_the_probe_picks_the_installed_candidate",
    ): Exempt(
        (("server", 1),),
        "the stub is probed and the request is refused before any spawn",
    ),
    (
        Path("crates/replen-lsp/tests/fixture.rs"),
        "with_no_marker_and_no_command_the_refusal_names_every_candidate",
    ): Exempt(
        (("server", 1),),
        "the stub is probed and the request is refused before any spawn",
    ),
    (Path("crates/replen-tools/src/diagnose.rs"), "table"): Exempt(
        (("script", 1),),
        "the formatter's program is /bin/sh and the script is its argument, so "
        "the script is opened for reading and never exec'd",
    ),
    (Path("crates/replen-tools/src/format.rs"), "script"): Exempt(
        (("path", 1),),
        "the formatter's program is /bin/sh and the script is its argument, so "
        "the script is opened for reading and never exec'd",
    ),
}

# `from_mode(0o755)` or `set_mode(0o755)`, the two ways a fixture is made
# executable here. They are matched apart because only `from_mode` says which
# path its mode belongs to; a `set_mode` mode belongs to the nearest following
# `set_permissions` call.
#
# The argument is an octal literal or a name: `crates/replen-secrets/src/file.rs`
# holds its mode in a `const`, and a check that read only literals would call
# that function unclassified. The name is resolved against the `const` items of
# the same file, and one it cannot resolve is a mode nothing here knows.
MODE = r"(0o[0-7]{3,4}|[A-Za-z_][A-Za-z0-9_]*)"
FROM_MODE = re.compile(rf"from_mode\(\s*{MODE}\s*\)")
SET_MODE = re.compile(rf"set_mode\(\s*{MODE}\s*\)")
CONST_MODE = re.compile(
    r"\bconst\s+([A-Za-z_][A-Za-z0-9_]*)\s*:\s*[A-Za-z0-9_:]+\s*=\s*0o([0-7]{3,4})\s*;"
)

# `File::create` is `fs::write` in two steps, and a launcher written that way
# is the same defect. The lookbehind keeps `PinnedFile::create`, a different
# function with a different argument list, out of it.
FILE_CREATE = re.compile(r"(?<!\w)File::create\s*\(")

# `OpenOptions` is the long form of the same call. Only a chain that asks for
# write access opens a writer a sibling's `fork` can inherit.
OPEN_OPTIONS = re.compile(
    r"OpenOptions::new\(\)((?:\s*\.\w+\s*\([^()]*\))*)\s*\.open\s*\("
)
WRITE_ACCESS = re.compile(r"\.(?:write|append|create)\(\s*true\s*\)")

# A function, at whatever depth: the region a write and its chmod must share.
# The `fn` is captured because `\s*` may consume the newlines above it, and the
# line reported must be the one a reader opens.
FUNCTION = re.compile(
    r"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?(fn)\s+\w+", re.MULTILINE
)


def _commented(text: str, index: int) -> bool:
    """Whether `index` sits in a `//` comment rather than in code."""
    start = text.rfind("\n", 0, index) + 1
    line = text[start:index]
    marker = line.find("//")
    if marker < 0:
        return False
    # An odd number of quotes before the marker means the `//` is inside a
    # string literal, which is not a comment.
    return line[:marker].count('"') % 2 == 0


def _arguments(text: str, opening: int) -> tuple[list[str], int]:
    """Read the top-level arguments of the call at `opening`, and where it ends."""
    depth = 0
    current: list[str] = []
    arguments: list[str] = []
    in_string = False
    escaped = False
    index = opening
    while index < len(text):
        character = text[index]
        if in_string:
            current.append(character)
            if escaped:
                escaped = False
            elif character == "\\":
                escaped = True
            elif character == '"':
                in_string = False
        elif character == '"':
            in_string = True
            current.append(character)
        elif character in "([{":
            depth += 1
            if depth > 1:
                current.append(character)
        elif character in ")]}":
            depth -= 1
            if depth == 0:
                arguments.append("".join(current).strip())
                return arguments, index + 1
            current.append(character)
        elif character == "," and depth == 1:
            arguments.append("".join(current).strip())
            current = []
        else:
            current.append(character)
        index += 1
    return arguments, index


def _calls(text: str, needle: str) -> list[tuple[int, int, list[str]]]:
    """Every call to `needle` outside a comment: start, end and arguments."""
    found: list[tuple[int, int, list[str]]] = []
    for match in re.finditer(re.escape(needle) + r"\s*\(", text):
        if _commented(text, match.start()):
            continue
        arguments, end = _arguments(text, match.end() - 1)
        found.append((match.start(), end, arguments))
    return found


def _path(expression: str) -> str:
    """One path expression, in the form a write and a chmod can be compared in."""
    return expression.strip().removeprefix("&").strip()


def _constants(text: str) -> dict[str, int]:
    """Every mode this file holds in a `const`, by name."""
    return {
        match.group(1): int(match.group(2), 8) for match in CONST_MODE.finditer(text)
    }


def _mode(token: str, constants: dict[str, int]) -> int | None:
    """Resolve the mode a `set_mode`/`from_mode` argument names, if the file says."""
    if token.startswith("0o"):
        return int(token, 0)
    return constants.get(token)


def _written(body: str) -> set[str]:
    """Every path `body` opens for writing, by the call that opens it."""
    written = {
        _path(arguments[0])
        for _, _, arguments in _calls(body, "fs::write")
        if arguments
    }
    for match in FILE_CREATE.finditer(body):
        if _commented(body, match.start()):
            continue
        arguments, _ = _arguments(body, match.end() - 1)
        if arguments:
            written.add(_path(arguments[0]))
    for match in OPEN_OPTIONS.finditer(body):
        if _commented(body, match.start()) or not WRITE_ACCESS.search(match.group(1)):
            continue
        arguments, _ = _arguments(body, match.end() - 1)
        if arguments:
            written.add(_path(arguments[0]))
    return written


def _functions(text: str) -> list[tuple[str, int, str]]:
    """Each function's name, starting line and body."""
    starts = [match.start() for match in FUNCTION.finditer(text)]
    if not starts:
        return [("<none>", 1, text)]
    regions: list[tuple[str, int, str]] = []
    for position, start in enumerate(starts):
        end = starts[position + 1] if position + 1 < len(starts) else len(text)
        matched = FUNCTION.match(text, start)
        if matched is None:  # the start came from this pattern, so it cannot be
            return regions
        keyword = matched.start(1)
        name = text[keyword + 2 : end].split("(", 1)[0].strip()
        line = text.count("\n", 0, keyword) + 1
        regions.append((name, line, text[start:end]))
    return regions


def _sites(paths: list[str]) -> tuple[tuple[str, int], ...]:
    """One function's executable paths, sorted, each with the sites targeting it."""
    return tuple(sorted(Counter(paths).items()))


def _phrase(sites: tuple[tuple[str, int], ...]) -> str:
    """Render a site list as prose: `path`, or `a` and `b`, or `c` (2 sites)."""
    parts = [
        f"`{site}`" if count == 1 else f"`{site}` ({count} sites)"
        for site, count in sites
    ]
    if not parts:
        return "no path"
    if len(parts) == 1:
        return parts[0]
    return ", ".join(parts[:-1]) + " and " + parts[-1]


def executable_writes() -> tuple[
    list[tuple[Path, str, int, tuple[tuple[str, int], ...]]], list[str]
]:
    """Every function that writes a path and chmods the same path executable."""
    found: list[tuple[Path, str, int, tuple[tuple[str, int], ...]]] = []
    unreadable: list[str] = []
    for path in sorted(CRATES.rglob("*.rs")):
        try:
            text = path.read_text(encoding="utf-8")
        except (OSError, UnicodeDecodeError) as error:
            unreadable.append(f"{path}: {error}")
            continue
        constants = _constants(text)
        for name, line, body in _functions(text):
            written = _written(body)
            if not written:
                continue
            set_modes = [
                (match.start(), _mode(match.group(1), constants))
                for match in SET_MODE.finditer(body)
            ]
            executed: list[str] = []
            for start, end, arguments in _calls(body, "set_permissions"):
                if not arguments:
                    continue
                inline = FROM_MODE.search(body, start, end)
                if inline:
                    mode: int | None = _mode(inline.group(1), constants)
                else:
                    # A `permissions.set_mode(0o755)` above this call is the
                    # mode it hands over; take the nearest one, so a `0o600`
                    # lock file in the same test does not borrow the `0o755`
                    # a directory chmod below it carries.
                    before = [
                        value
                        for position, value in set_modes
                        if position < start and value is not None
                    ]
                    mode = before[-1] if before else None
                if mode is None or not mode & 0o111:
                    continue
                if _path(arguments[0]) in written:
                    executed.append(_path(arguments[0]))
            if executed:
                found.append((path, name, line, _sites(executed)))
    return found, unreadable


def occurrences() -> tuple[list[tuple[Path, int, str]], list[str]]:
    """Every line that constructs the process temporary directory."""
    found: list[tuple[Path, int, str]] = []
    unreadable: list[str] = []
    for path in sorted(CRATES.rglob("*.rs")):
        try:
            text = path.read_text(encoding="utf-8")
        except (OSError, UnicodeDecodeError) as error:
            unreadable.append(f"{path}: {error}")
            continue
        for number, line in enumerate(text.splitlines(), start=1):
            if NEEDLE.search(line):
                found.append((path, number, line.strip()))
    return found, unreadable


def main() -> int:
    """Check the scratch-directory rules; return the gate's exit code."""
    if not CRATES.is_dir():
        print(
            f"tmpdir: no {CRATES}/ directory; run this from the repository root",
            file=sys.stderr,
        )
        return 2

    found, unreadable = occurrences()
    if unreadable:
        # An unreadable file is not a clean file: nothing was proven about it.
        for problem in unreadable:
            print(f"tmpdir: cannot read {problem}", file=sys.stderr)
        return 2

    problems: list[str] = []

    if len(found) != EXPECTED:
        for path, number, line in found:
            problems.append(f"{path}:{number}: {line}")
        problems.insert(
            0,
            f"expected exactly {EXPECTED} use of the process temporary directory "
            f"(in {HELPER}), found {len(found)}; fixtures belong under "
            f"`replen_testkit::tempdir`, whose root is /tmp/opencode",
        )
    else:
        path, number, line = found[0]
        if path != HELPER:
            problems.append(
                f"{path}:{number}: {line}\n"
                f"    the one allowed use is in {HELPER}; every other crate calls "
                f"`replen_testkit::tempdir::root()` or `replen_testkit::TempDir::new(..)`"
            )
        elif ".join(" not in line:
            problems.append(
                f"{path}:{number}: {line}\n"
                "    the helper must join a subdirectory onto the temporary "
                "directory, not return it: a fixture written straight into /tmp "
                "is the leak this check exists to stop"
            )

    launchers, launcher_unreadable = executable_writes()
    if launcher_unreadable:
        for problem in launcher_unreadable:
            print(f"tmpdir: cannot read {problem}", file=sys.stderr)
        return 2
    for path, name, number, sites in launchers:
        entry = NOT_EXECUTED.get((path, name))
        if entry is None:
            problems.append(
                f"{path}:{number}: {name} writes and chmods {_phrase(sites)} "
                "executable\n"
                "    a fixture this tree writes and then executes belongs in "
                "`replen_testkit::executable::install`: fs::write leaves a write "
                "descriptor a sibling test thread's `fork` inherits, and the exec "
                "then fails with ETXTBSY. A function nothing executes is "
                "classified in NOT_EXECUTED with its reason, by file, by function, "
                "and by the executable paths it names: a launcher added to a file "
                "or a function that is already classified is red until it is named."
            )
            continue
        named = dict(entry.sites)
        actual = dict(sites)
        for site, _ in sites:
            if site not in named:
                problems.append(
                    f"{path}:{number}: {name} writes and chmods `{site}` "
                    f"executable, and NOT_EXECUTED does not name it (it names "
                    f"{_phrase(entry.sites)})\n"
                    "    a second launcher inside an already-classified function is "
                    "still a launcher: name the site and say why nothing executes "
                    "it, or install it through `replen_testkit::executable::install`."
                )
        for site, count in sites:
            if site in named and named[site] != count:
                problems.append(
                    f"{path}:{number}: {name} writes and chmods `{site}` "
                    f"executable at {count} sites; NOT_EXECUTED names "
                    f"{named[site]}\n"
                    "    a second write and chmod of a path the entry already names "
                    "is a second launcher: name the count the function has, or "
                    "install the new one through `replen_testkit::executable::install`."
                )
        for site, _ in entry.sites:
            if site not in actual:
                problems.append(
                    f"{path}: {name} classified in NOT_EXECUTED as writing and "
                    f"chmoding `{site}` executable, but it no longer does; remove "
                    "the name rather than leaving a rule nobody can check"
                )
    classified = {(path, name) for path, name, _, _ in launchers}
    for (path, name), entry in NOT_EXECUTED.items():
        if (path, name) not in classified:
            problems.append(
                f"{path}: {name} classified in NOT_EXECUTED ({entry.reason}), but "
                "nothing there writes and chmods a path executable any more; "
                "remove the entry rather than leaving a rule nobody can check"
            )

    if problems:
        for problem in problems:
            print(f"tmpdir: {problem}")
        return 1

    path, number, _ = found[0]
    print(
        f"ok: one use of the process temporary directory, at {path}:{number}; "
        f"{len(launchers)} executable fixture(s), all classified"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
