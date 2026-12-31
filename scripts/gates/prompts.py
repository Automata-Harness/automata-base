#!/usr/bin/env python3
"""The prompt gate: the defects the research names, checked rather than remembered.

A prompt is read on every turn. The agent prompts under
`crates/automata-roles/prompts/` and `crates/automata-agent/prompts/`, and the
capability descriptions the REPL shows, are the two surfaces this check governs,
and both were written by hand. This gate turns the findings behind S5.12 into
six named defects, each of which fails the tree:

1. `description-too-short` - a capability description under three sentences.
   Selection is a decision the model makes from the description, and a
   one-liner does not carry the limits, the trigger and the result that decide
   it (S5.12 finding 1).
2. `description-no-when-not-to` - a description with no clause naming the case
   it does not own. Selection errors are relative, so the fix is relative: the
   clause names the sibling capability that owns the other case (finding 1).
3. `parameter-enum-as-string` - a parameter whose description enumerates a
   closed set (`one of `a`, `b``) while its declared type is a free string.
   A closed set belongs in the type, not the prose (finding 2).
4. `parameter-bare-name` - a parameter named after a bare noun (`name`, `text`)
   where a domain noun exists. The model has no type checker; the name is the
   type (finding 3).
5. `prompt-banned-phrase` - an agent prompt that asks for alternatives, deeper
   analysis or certainty. Those are the three measured wastes: they raise
   reasoning without raising success (finding 6).
6. `prompt-over-budget` - an agent prompt whose token count, under the
   harness's own meter, is over its budget. Longer is not better, and this is
   measured (finding 5).

Plus the two structural checks a prompt file already had a test for, repeated
here so one command catches them: the `automata-prompt` header names the file's role
and a positive version (`prompt-header`), and the file's FNV-1a fingerprint and
version are the ones `prompt.rs` pins (`prompt-stale-pin`). That last one is the
safety net the item relies on: edit a prompt without bumping its version and its
fingerprint and this reddens.

Both structural checks fail closed. A prompt whose version is not in the pinned
table is a prompt the pin does not cover, and a prompt with no budget is one the
meter does not hold, so each is a violation rather than a silent skip: a check
that goes quiet when its input moves is worse than no check, because it reports
a clean tree. A tree that carries prompts but a pin table with fewer rows than
there are prompts is exit 2, the gate's cannot-run: the corpus is there and the
pin is not, so nothing was checked.

# Why the capability corpus is the assembled REPL surface only

`python/automata_runtime/ai/` holds the generated stub modules, one per namespace,
and each module's docstrings and signatures are the exact text the model reads
through `help(ai.<ns>)`. The `automata-bridge` drift test regenerates them from the
Rust schema and compares the bytes, so reading the stub is reading the schema.

This prose gate checks the generated stub modules except the namespaces listed in
`OUT_OF_SCOPE` (declared outside `crates/automata-bridge`). The structural doc
audit - summary, long help, parameter and return descriptions, typed signatures -
runs on the capability schemas assembled by the production bridges, so the
`automata-tools`, `knowledge`, `lsp`, `vault` and `research` capabilities are
covered even though most have no generated stub module.

# The meter

`prompt-over-budget` uses the harness's own meter, `automata_context::ByteMeter`: one
line costs `ceil((bytes + 1) / 4)` tokens, summed over the text's lines. The
implementation here is that definition, restated in Python because the gate runs
before a build. `crates/automata-context/src/tokens.rs` is the source of the number.

Exit codes follow the gate convention: 0 clean, 1 a violation, 2 could not run.
A root with no prompt file and no capability module is exit 2, not 0: that is
the corpus having moved, and a checker reading the wrong place must not report a
clean tree.
"""

from __future__ import annotations

import argparse
import ast
import re
import sys
from pathlib import Path
from typing import override

# The namespaces this prose gate governs. The four below are declared outside
# automata-bridge and are hand-written or generated from another crate's schema,
# so this gate's three-sentence / when-not-to shape does not govern them here.
# Their structural docs (summary, long help, parameter and return descriptions,
# typed signatures) are checked on the schemas by the documentation audits in
# automata-daemon, automata-cli, automata-vault-tools and automata-bridge.
OUT_OF_SCOPE = {
    "knowledge": "declared by automata-knowledge; docs audited by automata-daemon",
    "lsp": "declared by automata-lsp; docs audited by automata-daemon",
    "todo": "declared by automata-board; docs audited by its crate",
    "vault": "declared by automata-vault; docs audited by automata-vault-tools",
}

# The three measured wastes, by phrase (finding 6). A prompt that asks for one
# of these spends tokens on reasoning that the benchmark found does not raise
# success. Matched case-insensitively on whole phrases.
BANNED_PHRASES = (
    "consider alternative",
    "consider other",
    "explore alternative",
    "deeper analysis",
    "think step by step",
    "think carefully",
    "be thorough",
    "be certain",
    "make sure",
    "double-check",
    "double check",
    "take your time",
    "verify your work",
    "as an ai",
)

# The most tokens each role's prompt may cost under `ByteMeter`. A budget, not a
# target: the rewrite trims to these and the check holds the line. The numbers
# are the post-rewrite size rounded up, so a later addition that pushes a prompt
# past its budget is a decision a reviewer sees rather than a drift nobody
# notices.
BUDGETS = {
    "harness": 800,
    "plan": 950,
    "orchestrator": 760,
    "implementer": 1080,
    "reviewer": 830,
    "mentor": 1700,
}

# A parameter name that is a bare noun where a domain noun exists (finding 3).
# `path` is not here: a file path is a domain concept. Neither are `name` and
# `text`: inside `capability.describe` the name is the capability's, and inside
# `labels.suggest` the text is the prompt's, so each is the domain noun for its
# capability rather than a placeholder that could be anything. These are the
# words that name the type instead of the thing.
BARE_NAMES = frozenset(
    {"value", "data", "item", "thing", "arg", "args", "input", "output"}
)

# A description that enumerates a closed set in prose (finding 2).
ENUMERATED = re.compile(r"(?i)\bone of\b")
# A description that names the case it does not own (finding 1). The markers
# are explicit on purpose: "rather than" appears in ordinary prose and matched
# by accident, so the clause has to say `not for`, `do not use`, `when not to`
# or `use <sibling> instead` to count.
#
# This tuple is the one place the markers live. The Rust five-parts test in
# `crates/automata-bridge/src/capabilities.rs` embeds this file and parses this
# tuple rather than restating the words, so the Python gate and the Rust test
# cannot disagree about what a "when not to" clause looks like.
WHEN_NOT_TO_MARKERS = (
    "not for",
    "do not use",
    "don't use",
    "when not to",
    "instead of",
)
WHEN_NOT_TO = re.compile(
    r"(?i)("
    + "|".join(rf"\b{re.escape(marker)}\b" for marker in WHEN_NOT_TO_MARKERS)
    + r"|\buse `[^`]+` instead\b)"
)
# A sentence boundary: `.`, `!` or `?` followed by whitespace or end, not a
# decimal point or a dotted path.
SENTENCE = re.compile(r"[.!?](?=\s|$)")
# A capability description under three sentences says what the call does and
# stops before saying when to reach for it; S5.12 measured that as the defect.
MIN_SENTENCES = 3


class Violation:
    """One defect, with the code the gate names and where it is."""

    def __init__(self, code: str, where: str, detail: str) -> None:
        """Record one defect: its code, where it is, and the detail."""
        self.code = code
        self.where = where
        self.detail = detail

    @override
    def __str__(self) -> str:
        """Render the defect as `where: code: detail`."""
        return f"{self.where}: {self.code}: {self.detail}"


def tokens(text: str) -> int:
    """Meter `text` the harness's own way: `ceil((bytes + 1) / 4)` per line, summed."""
    total = 0
    for line in text.split("\n"):
        total += (len(line.encode()) + 1 + 3) // 4
    return total


def fnv1a64(data: bytes) -> str:
    """FNV-1a, 64-bit, sixteen hex digits: the prompt fingerprint `prompt.rs` pins."""
    digest = 0xCBF29CE484222325
    for byte in data:
        digest ^= byte
        digest = (digest * 0x100000001B3) & 0xFFFFFFFFFFFFFFFF
    return f"{digest:016x}"


def sentences(body: str) -> int:
    """Count sentences in a description body, ignoring blank lines."""
    text = " ".join(line.strip() for line in body.splitlines() if line.strip())
    return len(SENTENCE.findall(text))


def pinned(root: Path) -> dict[str, tuple[int, str]]:
    """Read the `(role, version, fingerprint)` pins from roles and the harness."""
    table: dict[str, tuple[int, str]] = {}
    source = root / "crates/automata-roles/src/prompt.rs"
    if source.is_file():
        row = re.compile(r'\(RoleId::(\w+),\s*(\d+),\s*"([0-9a-f]{16})"\)')
        for match in row.finditer(source.read_text()):
            role = match.group(1).lower()
            table[role] = (int(match.group(2)), match.group(3))
    harness = root / "crates/automata-agent/src/harness.rs"
    if harness.is_file():
        row = re.compile(
            r'HARNESS_PIN:\s*\(u32,\s*&str\)\s*=\s*\((\d+),\s*"([0-9a-f]{16})"\)'
        )
        match = row.search(harness.read_text())
        if match is not None:
            table["harness"] = (int(match.group(1)), match.group(2))
    return table


def check_prompt(path: Path, table: dict[str, tuple[int, str]]) -> list[Violation]:
    """Read the header, the pin, the phrase list and the budget for one prompt."""
    found: list[Violation] = []
    text = path.read_text()
    name = path.stem
    first = text.splitlines()[0] if text else ""
    header = re.fullmatch(r"<!-- automata-prompt role=(\w+) version=(\d+) -->", first)
    if header is None:
        found.append(
            Violation(
                "prompt-header",
                str(path),
                "the first line is not `<!-- automata-prompt role=<role> version=<n> -->`",
            )
        )
    else:
        role, version = header.group(1), int(header.group(2))
        if role != name:
            found.append(
                Violation(
                    "prompt-header",
                    str(path),
                    f"the header names `{role}`, the file is `{name}`",
                )
            )
        if version < 1:
            found.append(
                Violation("prompt-header", str(path), "the version starts at 1")
            )
        if name in table:
            pinned_version, pinned_hash = table[name]
            if version != pinned_version:
                found.append(
                    Violation(
                        "prompt-stale-pin",
                        str(path),
                        f"the file declares version {version}, the pin is {pinned_version}",
                    )
                )
            digest = fnv1a64(path.read_bytes())
            if digest != pinned_hash:
                found.append(
                    Violation(
                        "prompt-stale-pin",
                        str(path),
                        f"fingerprint {digest} is not the pin {pinned_hash}",
                    )
                )
        else:
            # A prompt the pin does not cover is a prompt nothing holds: the
            # check would otherwise go quiet on exactly the file a careless
            # `git add` introduced.
            found.append(
                Violation(
                    "prompt-stale-pin",
                    str(path),
                    "no row in the pinned table covers this prompt",
                )
            )

    lowered = text.lower()
    found.extend(
        Violation(
            "prompt-banned-phrase",
            str(path),
            f"asks for `{phrase}`, a measured waste",
        )
        for phrase in BANNED_PHRASES
        if phrase in lowered
    )

    cost = tokens(text)
    budget = BUDGETS.get(name)
    if budget is None:
        # Every prompt is budgeted: a file the table does not know is a file
        # the meter does not hold, and "no budget" would otherwise read as
        # "within budget".
        found.append(
            Violation(
                "prompt-unbudgeted",
                str(path),
                f"{cost} tokens and no budget; add `{name}` to BUDGETS",
            )
        )
    elif cost > budget:
        found.append(
            Violation(
                "prompt-over-budget",
                str(path),
                f"{cost} tokens over a budget of {budget}",
            )
        )
    return found


def docstring_body(doc: str) -> tuple[str, dict[str, str]]:
    """Split a stub docstring into its description body and its `Args:` map."""
    args: dict[str, str] = {}
    body, _, tail = doc.partition("\nArgs:")
    for line in tail.splitlines():
        stripped = line.strip()
        if stripped.startswith("Returns:"):
            break
        if not stripped:
            continue
        key, sep, value = stripped.partition(": ")
        if sep:
            args[key] = value
    return body, args


def annotation(node: ast.expr | None) -> str:
    """Return the annotation as written, or `str` when a parameter has none."""
    if node is None:
        return ""
    return ast.unparse(node)


def check_capability(path: Path) -> list[Violation]:
    """Report the four description defects for one generated stub module."""
    found: list[Violation] = []
    tree = ast.parse(path.read_text())
    for node in tree.body:
        if not isinstance(node, ast.FunctionDef):
            continue
        doc = ast.get_docstring(node, clean=True)
        if doc is None:
            found.append(
                Violation(
                    "description-too-short",
                    str(path),
                    f"`{node.name}` has no description",
                )
            )
            continue
        body, args = docstring_body(doc)
        where = f"{path}:{node.lineno} `{node.name}`"

        count = sentences(body)
        if count < MIN_SENTENCES:
            found.append(
                Violation(
                    "description-too-short",
                    where,
                    f"{count} sentence(s); the floor is three",
                )
            )
        if WHEN_NOT_TO.search(body) is None:
            found.append(
                Violation(
                    "description-no-when-not-to",
                    where,
                    "no clause names the case it does not own",
                )
            )

        for arg in node.args.args:
            kind = annotation(arg.annotation)
            description = args.get(arg.arg, "")
            if ENUMERATED.search(description) and kind.replace(" | None", "") == "str":
                found.append(
                    Violation(
                        "parameter-enum-as-string",
                        where,
                        f"`{arg.arg}` enumerates a closed set but is a free `str`",
                    )
                )
            if arg.arg in BARE_NAMES:
                found.append(
                    Violation(
                        "parameter-bare-name",
                        where,
                        f"`{arg.arg}` is a bare noun; name the domain concept",
                    )
                )
    return found


# The prompts live in the crates that embed them, so each crate's package
# carries the bytes its `include_str!` reads. The legacy root directory is not
# scanned: a prompt that drifted back there would be a second copy nothing ships.
PROMPT_DIRS = (
    "crates/automata-roles/prompts",
    "crates/automata-agent/prompts",
)


def corpus(root: Path) -> tuple[list[Path], list[Path]]:
    """Find the prompt files and the in-scope capability modules under `root`."""
    prompts: list[Path] = []
    for relative in PROMPT_DIRS:
        directory = root / relative
        if directory.is_dir():
            prompts.extend(sorted(directory.glob("*.md")))
    modules: list[Path] = []
    ai = root / "python/automata_runtime/ai"
    if ai.is_dir():
        for path in sorted(ai.glob("*.py")):
            stem = path.stem
            if stem.startswith("_") or stem in OUT_OF_SCOPE:
                continue
            modules.append(path)
    return prompts, modules


def main(argv: list[str] | None = None) -> int:
    """Check the prompt surfaces; return the gate's exit code."""
    parser = argparse.ArgumentParser(
        description="Check the prompt surfaces for the defects S5.12 names."
    )
    parser.add_argument(
        "--root",
        type=Path,
        default=Path.cwd(),
        help="the tree to check (default: the current directory)",
    )
    options = parser.parse_args(argv)
    root = Path(options.root)
    if not root.is_dir():
        print(f"prompts: cannot read {root}", file=sys.stderr)
        return 2

    prompts, modules = corpus(root)
    if not prompts and not modules:
        print(
            f"prompts: no prompt files and no capability modules under {root}; "
            "the corpus moved and this gate reads the wrong place",
            file=sys.stderr,
        )
        return 2

    table = pinned(root)
    if prompts and len(table) < len(prompts):
        print(
            f"prompts: {len(prompts)} prompt file(s) under {root} but the pinned "
            f"table in crates/automata-roles/src/prompt.rs parsed to {len(table)} row(s); "
            "the pin is gone and nothing was checked",
            file=sys.stderr,
        )
        return 2
    found: list[Violation] = []
    for path in prompts:
        found.extend(check_prompt(path, table))
    for path in modules:
        found.extend(check_capability(path))

    for violation in found:
        print(violation)
    if found:
        print(f"prompts: {len(found)} violation(s)", file=sys.stderr)
        return 1
    print(
        f"prompts: clean ({len(prompts)} prompt file(s), {len(modules)} capability module(s))"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
