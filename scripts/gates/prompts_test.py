#!/usr/bin/env python3
"""The controls for `scripts/gates/prompts.py`: one planted defect, one red.

A gate that names six defects and has never been watched reject one is a gate
that might be rejecting nothing. This is the test of the test: each of the six
defects is planted in a whole small tree, the real gate is run against that
tree, and the case requires exit 1 with the defect's own code in the output.
Two more cases hold the edges: a clean tree is 0, and a tree with no corpus is
2 rather than a clean 0, because a checker that read the wrong place must not
report a clean tree.

The fixture root is `REPLEN_TEST_TMPDIR` when set and `/tmp/opencode` otherwise,
outside every repository, the same rule `skills_test.py` follows.

Cases:

1. a clean tree is 0;
2. a description of one sentence is `description-too-short`;
3. a description with no `not for` clause is `description-no-when-not-to`;
4. a parameter that says `one of` but is a free `str` is `parameter-enum-as-string`;
5. a parameter named `text` is `parameter-bare-name`;
6. a prompt that says "be thorough" is `prompt-banned-phrase`;
7. a prompt over its budget is `prompt-over-budget`;
8. a prompt whose fingerprint is not the pin is `prompt-stale-pin`;
9. a prompt whose fingerprint matches and whose version does not is
   `prompt-stale-pin`: the branch a `git checkout` of an old prompt leaves;
10. a prompt with no row in the pinned table is `prompt-stale-pin` rather than
    a silent skip;
11. a prompt with no budget entry is `prompt-unbudgeted`, so "no budget" cannot
    read as "within budget";
12. a tree whose pin table has fewer rows than there are prompts is 2: the pin
    is gone and nothing was checked, which is not a clean tree;
13. a tree with no prompt and no module is 2;
14. the real tree is 0, so the gate the item ships is green on the tree it ships.

Every case that carries a prompt carries a matching pin, because the gate now
fails closed on a prompt the pin does not cover. A case whose pin was left out
would redden on the pin instead of on the defect it plants, and would prove
nothing.
"""

from __future__ import annotations

import contextlib
import io
import os
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import prompts as gate

REPO = Path(__file__).resolve().parents[2]

CLEAN_PROMPT = """<!-- replen-prompt role=plan version=1 -->

# Plan

You decide the decomposition of one milestone into work items, one slice each.
"""

CLEAN_MODULE = '''"""A clean module for the fixture."""

from __future__ import annotations

def read(path: str) -> dict[str, object]:
    """Read a bounded slice of a file.

    At most 4096 bytes come back, paged by offset.
    Not for writing: `write` owns that.

    Args:
        path: The file, relative to the workspace root.

    Returns:
        The slice.
    """
    return {}
'''

SHORT_MODULE = CLEAN_MODULE.replace(
    "Read a bounded slice of a file.\n\n    At most 4096 bytes come back, paged by offset.\n    Not for writing: `write` owns that.",
    "Read a file.",
)

NO_WHEN_MODULE = CLEAN_MODULE.replace("    Not for writing: `write` owns that.\n", "")

ENUM_MODULE = CLEAN_MODULE.replace(
    "def read(path: str)",
    "def read(path: str, mode: str)",
).replace(
    "        path: The file, relative to the workspace root.",
    "        path: The file, relative to the workspace root.\n"
    "        mode: One of `fast` or `thorough`.",
)

BARE_MODULE = CLEAN_MODULE.replace(
    "def read(path: str)", "def read(value: str)"
).replace(
    "        path: The file, relative to the workspace root.",
    "        value: The file, relative to the workspace root.",
)


def pin(rows: list[tuple[str, int, str]]) -> str:
    """Return a `prompt.rs` whose pinned table holds exactly `rows`."""
    body = "\n".join(
        f'        (RoleId::{role}, {version}, "{digest}"),'
        for role, version, digest in rows
    )
    return (
        "mod pinned {\n"
        f"    const PINNED: [(RoleId, u32, &str); {len(rows)}] = [\n{body}\n    ];\n"
        "}\n"
    )


def pin_of(text: str, role: str = "Plan", version: int = 1) -> str:
    """Return a pin that matches `text` at `version`: the row the gate must accept."""
    return pin([(role, version, gate.fnv1a64(text.encode()))])


def build(root: Path, files: dict[str, str]) -> None:
    for relative, content in files.items():
        path = root / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content)


def run(root: Path) -> tuple[int, str]:
    out, err = io.StringIO(), io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
        code = gate.main(["--root", str(root)])
    return code, out.getvalue() + err.getvalue()


def scratch_root() -> Path:
    base = Path(os.environ.get("REPLEN_TEST_TMPDIR") or "/tmp/opencode")
    base.mkdir(parents=True, exist_ok=True)
    return base


def over_budget_prompt() -> str:
    body = "\n".join(
        "A line of prose that costs tokens on every turn." for _ in range(300)
    )
    return f"<!-- replen-prompt role=plan version=1 -->\n\n# Plan\n\n{body}\n"


CASES: list[tuple[str, dict[str, str], int, str | None]] = [
    (
        "clean",
        {
            "prompts/plan.md": CLEAN_PROMPT,
            "python/replen_runtime/ai/x.py": CLEAN_MODULE,
            "crates/replen-roles/src/prompt.rs": pin_of(CLEAN_PROMPT),
        },
        0,
        None,
    ),
    (
        "short description",
        {
            "prompts/plan.md": CLEAN_PROMPT,
            "python/replen_runtime/ai/x.py": SHORT_MODULE,
            "crates/replen-roles/src/prompt.rs": pin_of(CLEAN_PROMPT),
        },
        1,
        "description-too-short",
    ),
    (
        "no when-not-to",
        {
            "prompts/plan.md": CLEAN_PROMPT,
            "python/replen_runtime/ai/x.py": NO_WHEN_MODULE,
            "crates/replen-roles/src/prompt.rs": pin_of(CLEAN_PROMPT),
        },
        1,
        "description-no-when-not-to",
    ),
    (
        "enum as string",
        {
            "prompts/plan.md": CLEAN_PROMPT,
            "python/replen_runtime/ai/x.py": ENUM_MODULE,
            "crates/replen-roles/src/prompt.rs": pin_of(CLEAN_PROMPT),
        },
        1,
        "parameter-enum-as-string",
    ),
    (
        "bare name",
        {
            "prompts/plan.md": CLEAN_PROMPT,
            "python/replen_runtime/ai/x.py": BARE_MODULE,
            "crates/replen-roles/src/prompt.rs": pin_of(CLEAN_PROMPT),
        },
        1,
        "parameter-bare-name",
    ),
    (
        # The pin is recomputed over the mutated bytes, so the only defect left
        # standing is the phrase: a case that reddened on the fingerprint too
        # would not prove the phrase list does anything.
        "banned phrase",
        {
            "prompts/plan.md": CLEAN_PROMPT + "\nBe thorough.\n",
            "crates/replen-roles/src/prompt.rs": pin_of(
                CLEAN_PROMPT + "\nBe thorough.\n"
            ),
        },
        1,
        "prompt-banned-phrase",
    ),
    (
        "over budget",
        {
            "prompts/plan.md": over_budget_prompt(),
            "crates/replen-roles/src/prompt.rs": pin_of(over_budget_prompt()),
        },
        1,
        "prompt-over-budget",
    ),
    (
        "stale fingerprint",
        {
            "prompts/plan.md": CLEAN_PROMPT,
            "crates/replen-roles/src/prompt.rs": pin([("Plan", 1, "0000000000000000")]),
        },
        1,
        "prompt-stale-pin",
    ),
    (
        # The fingerprint matches and the version does not: the branch a
        # `git checkout` of an old prompt leaves behind, and the one the
        # fingerprint-only control above never reached.
        "stale version",
        {
            "prompts/plan.md": CLEAN_PROMPT,
            "crates/replen-roles/src/prompt.rs": pin_of(CLEAN_PROMPT, version=2),
        },
        1,
        "the file declares version 1, the pin is 2",
    ),
    (
        # A prompt the pin does not cover is a violation, not a skip: the gate
        # must not go quiet on a file a careless `git add` introduced. The table
        # has as many rows as there are prompts, so the cannot-run above does
        # not fire and this branch is the one under test.
        "unpinned prompt",
        {
            "prompts/plan.md": CLEAN_PROMPT,
            "prompts/reviewer.md": CLEAN_PROMPT.replace("role=plan", "role=reviewer"),
            "crates/replen-roles/src/prompt.rs": pin(
                [
                    ("Plan", 1, gate.fnv1a64(CLEAN_PROMPT.encode())),
                    ("Mentor", 1, "0000000000000000"),
                ]
            ),
        },
        1,
        "no row in the pinned table covers this prompt",
    ),
    (
        # A prompt with no budget is a violation too: "no budget" must not read
        # as "within budget".
        "unbudgeted prompt",
        {
            "prompts/x.md": CLEAN_PROMPT.replace("role=plan", "role=x"),
            "crates/replen-roles/src/prompt.rs": pin_of(
                CLEAN_PROMPT.replace("role=plan", "role=x"), role="X"
            ),
        },
        1,
        "prompt-unbudgeted",
    ),
    (
        # The tree has prompts and the pin table has fewer rows than there are
        # prompts: the corpus is there and the pin is not, so the gate cannot
        # run and says 2 rather than reporting a clean tree.
        "pin table too short",
        {
            "prompts/plan.md": CLEAN_PROMPT,
            "prompts/reviewer.md": CLEAN_PROMPT.replace("role=plan", "role=reviewer"),
            "crates/replen-roles/src/prompt.rs": pin_of(CLEAN_PROMPT),
        },
        2,
        "the pin is gone",
    ),
    ("no corpus", {}, 2, "the corpus moved"),
]


def main() -> int:
    failures = 0
    total = 0
    for name, files, expected, carried in CASES:
        total += 1
        with tempfile.TemporaryDirectory(
            prefix="prompts-gate-", dir=scratch_root()
        ) as scratch:
            root = Path(scratch)
            build(root, files)
            code, output = run(root)
        ok = code == expected and (carried is None or carried in output)
        if not ok:
            failures += 1
            print(f"FAIL {name}: exit {code}, expected {expected}; output: {output!r}")

    total += 1
    code, output = run(REPO)
    if code != 0:
        failures += 1
        print(f"FAIL real tree: exit {code}; output: {output!r}")

    if failures:
        print(f"prompts_test: {failures} of {total} controls did not behave as written")
        return 1
    print(f"ok: {total} controls on scripts/gates/prompts.py")
    return 0


if __name__ == "__main__":
    sys.exit(main())
