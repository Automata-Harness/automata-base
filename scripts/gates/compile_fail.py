#!/usr/bin/env python3
"""Every `compile_fail` doctest names the diagnostic it emits, and this proves it.

Rustdoc accepts *any* compile error for a `` ```compile_fail `` fence. The test
passes when the snippet fails, for whatever reason: a typo, a missing import, an
error the fence was never about. F0.10 proved the extreme by construction -
`` ```compile_fail,E9999 `` passes on this toolchain, because rustdoc never reads
the code after the comma. A fence that names no code is therefore a claim with no
content, and a fence that names the wrong code is a false claim about what is
guarded. F0.10 counted 39 such fences and could repair only the one it owned.
On this tree the checker reads 28 fences under `crates/*/src`, and the 13 that
failed when it was written are repaired in the same commit that wires it into
the gate: a wired step that reds cannot land the commit that adds it, so the
checker and the tree it passes on ship together.

# The claim rule, and it is the only form

A fence claims its diagnostic in its **info string**, and nowhere else:

    ```compile_fail,E0308

- the info string must be exactly `compile_fail,Exxxx`, with `Exxxx` four
  decimal digits after the `E`;
- `` ```compile_fail `` with no code is a violation: it names nothing, which is
  the defect this check exists for;
- any other spelling - `compile_fail, E0308`, `compile_fail E0308`,
  `compile_fail,E308`, `compile_fail,E0308,` - is malformed and is a violation
  naming the string it found, so there is no second form to drift into;
- prose that mentions `error[E0308]` beside a fence does **not** satisfy the
  rule. Prose is not read. A snippet whose only claim is a sentence is
  unannotated.

# What "the code it emits" means

The checker extracts the snippet, rebuilds it the way rustdoc does (hidden `#`
lines are code, a snippet with no `fn main` is wrapped in one), compiles it with
the workspace's own toolchain against the workspace's own crates, and reads every
`error[Exxxx]` from the compiler. The claimed code must appear among them. A
snippet that compiles cleanly is a violation, and so is one that fails without
any diagnostic code at all: neither can satisfy a claim.

Membership rather than "the first error" is deliberate. A snippet may emit more
than one diagnostic - `crates/replen-errors/src/report.rs` emits `E0277` and `E0308`
together - and the fence's claim is about the property it demonstrates, not about
the order rustc happens to print in.

The toolchain is resolved the way cargo resolves it: `rustup which rustc` run from
the workspace root honours `rust-toolchain.toml`, which pins 1.100.0 here. A
`rustc` from PATH that disagrees with the artifacts is not a tree defect, so the
resulting `E0514` is this script's cannot-run (2), never a violation.

Only `crates/*/src/**/*.rs` is read. That is where a doctest lives: rustdoc
compiles the fences in a crate's documentation, and a fence in `docs/` is prose
no test ever runs.

# Exit codes

0 clean, 1 a violation, 2 could not run (no `crates/` directory, no `rustc`,
`cargo` absent or the workspace does not check, a toolchain mismatch).

`--self-test` builds fixtures under `REPLEN_TEST_TMPDIR` (or `/tmp/opencode`) and
drives the checker against them. Each case is a guard: the right code passes and
the wrong one reds; an unannotated fence, a malformed claim, a claim with a tail,
a snippet that compiles and one that fails without a code each red; a claim found
among several emitted codes passes; a fence indented inside a list item reads its
hidden lines as code; a snippet that names a crate outside the workspace gets
that crate; and the CLI answers 2 for a bare run and for a host with no
toolchain. A checker that only ever ran clean has not shown which direction it
reads, and a guard no case can trip is a guard nobody should trust.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import TypedDict, cast, override

EXIT_CLEAN = 0
EXIT_VIOLATION = 1
EXIT_CANNOT_RUN = 2

# The one claim form. Anything else after `compile_fail` is malformed.
CLAIM = re.compile(r"compile_fail,(E[0-9]{4})")
# What the compiler says, and the code the fence claims.
DIAGNOSTIC = re.compile(r"error\[(E[0-9]{4})\]")
# A fence line in a doc comment: `/// ```compile_fail,E0308`, `//! ...` or a
# block doc comment's ` * ...`. The prefix is required so a fence spelled inside
# a Rust string is not mistaken for one. `lead` is the fence's own indentation
# after the prefix: markdown allows it, and a fence inside a numbered list is
# indented with the item.
FENCE = re.compile(r"^\s*(?:///|//!|\*)(?P<lead>\s*)```(?P<info>.*)$")
# A line of the same doc comment, with its prefix removed. The single optional
# space is the one rustdoc's own reader drops; the rest is the line's indent.
DOC_LINE = re.compile(r"^\s*(?:///|//!|\*)\s?(?P<text>.*)$")
# A snippet that declares its own `main` is not wrapped in one.
HAS_MAIN = re.compile(r"\bfn\s+main\b")
# The workspace edition, so a snippet is compiled as the crate is.
EDITION_ROW = re.compile(r'^\s*edition\s*=\s*"([0-9]+)"', re.MULTILINE)
# The version mismatch that means the compiler is not the one that built the
# tree. It is never a claim about a snippet.
VERSION_MISMATCH = "E0514"
# The same defect one layer down: two copies of one crate, one from the sysroot
# and one from the build. Also never a claim about a snippet.
ARTIFACT_COLLISION = "E0460"
# The head of a Rust path: `serde_json` in `serde_json::json!`. Only the head is
# matched, and `named_crates` keeps the ones that are crates this build
# produced, so a module, a type or a macro of the same shape is skipped.
PATH_HEAD = re.compile(r"(?<![\w:])([A-Za-z_][\w]*)::")


class CannotRunError(Exception):
    """The check could not be asked: a missing tool, an unbuilt workspace."""


class ArtifactTarget(TypedDict):
    """The part of a cargo target a snippet's externs are read from."""

    kind: list[str]
    name: str


class ArtifactRow(TypedDict, total=False):
    """One `compiler-artifact` message from `cargo check --message-format=json`."""

    reason: str
    target: ArtifactTarget
    filenames: list[str]
    package_id: str


class Violation:
    """One fence whose claim its snippet does not keep."""

    def __init__(self, where: str, info: str, detail: str) -> None:
        """Record the fence, the info string it carries and what is wrong."""
        self.where = where
        self.info = info
        self.detail = detail

    @override
    def __str__(self) -> str:
        """Render the fence as `path:line: info: detail`."""
        return f"{self.where}: {self.info}: {self.detail}"


class Toolchain:
    """What a snippet needs to be compiled: a rustc, its crates, its edition."""

    def __init__(
        self,
        rustc: str,
        externs: dict[str, str],
        available: dict[str, str],
        search: list[str],
        edition: str,
    ) -> None:
        """Record the compiler, the workspace crates, every crate and the search path.

        `externs` is the workspace's own crates, which every snippet starts with.
        `available` adds the registry crates, which a snippet that names one
        directly needs passed as `--extern` as well.
        """
        self.rustc = rustc
        self.externs = externs
        self.available = available
        self.search = search
        self.edition = edition


def snippets(path: Path) -> list[tuple[int, str, list[str]]]:
    """Return every `compile_fail` fence in `path`: line, info string, body."""
    found: list[tuple[int, str, list[str]]] = []
    lines = path.read_text(encoding="utf-8").split("\n")
    index = 0
    while index < len(lines):
        match = FENCE.match(lines[index])
        if match is None or not match.group("info").startswith("compile_fail"):
            index += 1
            continue
        start = index + 1
        indent = len(match.group("lead"))
        body: list[str] = []
        index += 1
        while index < len(lines):
            inner = DOC_LINE.match(lines[index])
            if inner is None or inner.group("text").lstrip().startswith("```"):
                break
            # Strip up to the fence's own indentation, which is markdown's rule
            # for a fence inside a list item. Without it a hidden `# line` stays
            # indented and is compiled as code the reader was told was hidden.
            body.append(unindent(inner.group("text"), indent))
            index += 1
        found.append((start, match.group("info"), body))
        index += 1
    return found


def unindent(text: str, width: int) -> str:
    """Remove up to `width` leading spaces, as markdown strips a fence's indent."""
    stripped = len(text) - len(text.lstrip(" "))
    return text[min(stripped, width) :]


def source_of(body: list[str]) -> str:
    """Rebuild a fence body the way rustdoc compiles it.

    A line beginning `# ` is hidden from the reader and is code; a bare `#` is a
    blank hidden line. A snippet with no `fn main` is wrapped in one, which is
    rustdoc's rule and the reason a fence may be a list of statements.
    """
    lines: list[str] = []
    for line in body:
        if line.startswith("# "):
            lines.append(line[2:])
        elif line.strip() == "#":
            lines.append("")
        else:
            lines.append(line)
    source = "\n".join(lines)
    if HAS_MAIN.search(source) is None:
        source = "fn main() {\n" + source + "\n}"
    return "#![allow(unused)]\n" + source


def named_crates(source: str, toolchain: Toolchain) -> dict[str, str]:
    """Return the externs a snippet needs: its workspace crates and the ones it names.

    Since edition 2018 a crate found through `-L dependency` resolves as a
    *transitive* dependency but is not in the snippet's extern prelude, so a
    snippet that names a registry crate directly - `serde_json::json!` in
    `crates/replen-roles/src/schema.rs` - needs that crate passed as `--extern`.
    Every crate of the build cannot be passed: `--extern hashbrown=...` collides
    with the sysroot copy std was compiled against and fails with E0460.

    So the set is read off the source: each `name::` path segment that is a
    crate this build produced. A path that names a module, a type or a macro is
    not in the build's crate set and is skipped, and the workspace's own crates
    are always included because a fence in a crate's documentation names them.
    """
    named = dict(toolchain.externs)
    for match in PATH_HEAD.finditer(source):
        name = match.group(1)
        if name in toolchain.available:
            named.setdefault(name, toolchain.available[name])
    return named


def compile_snippet(source: str, toolchain: Toolchain, scratch: Path) -> str:
    """Compile `source` and return rustc's diagnostics."""
    path = scratch / "snippet.rs"
    path.write_text(source, encoding="utf-8")
    command = [
        toolchain.rustc,
        "--edition",
        toolchain.edition,
        "--crate-type",
        "bin",
        "--emit=metadata",
        "--cap-lints",
        "allow",
        "-o",
        str(scratch / "snippet.rmeta"),
    ]
    for name, artifact in sorted(named_crates(source, toolchain).items()):
        command += ["--extern", f"{name}={artifact}"]
    for directory in toolchain.search:
        command += ["-L", f"dependency={directory}"]
    command.append(str(path))
    try:
        result = subprocess.run(command, capture_output=True, text=True, check=False)
    except OSError as error:
        msg = f"could not run rustc ({toolchain.rustc}): {error}"
        raise CannotRunError(msg) from error
    if VERSION_MISMATCH in result.stderr or ARTIFACT_COLLISION in result.stderr:
        msg = (
            f"the rustc at {toolchain.rustc} did not build the workspace's "
            "artifacts: compiler and artifacts disagree on a version, so no "
            "snippet's diagnostics can be read"
        )
        raise CannotRunError(msg)
    return result.stderr


def emitted_codes(source: str, toolchain: Toolchain, scratch: Path) -> list[str]:
    """Compile `source` and return the distinct `error[Exxxx]` codes it emits."""
    return sorted(set(DIAGNOSTIC.findall(compile_snippet(source, toolchain, scratch))))


def check(root: Path, toolchain: Toolchain, scratch: Path) -> list[Violation]:
    """Check every `compile_fail` fence under `root/crates/*/src`."""
    found: list[Violation] = []
    paths = sorted((root / "crates").glob("*/src/**/*.rs"))
    for path in paths:
        for line, info, body in snippets(path):
            where = f"{path.relative_to(root)}:{line}"
            violation = _claim_violation(where, info, body, toolchain, scratch)
            if violation is not None:
                found.append(violation)
    return found


def _claim_violation(
    where: str, info: str, body: list[str], toolchain: Toolchain, scratch: Path
) -> Violation | None:
    """Answer for one fence: the violation it carries, or None when it holds."""
    if info == "compile_fail":
        detail = "names no diagnostic; the claim rule is `compile_fail,Exxxx`"
        return Violation(where, info, detail)
    claim = CLAIM.fullmatch(info)
    if claim is None:
        detail = (
            "malformed claim; the claim rule is `compile_fail,Exxxx` and nothing else"
        )
        return Violation(where, info, detail)
    wanted = claim.group(1)
    codes = emitted_codes(source_of(body), toolchain, scratch)
    if not codes:
        detail = (
            f"the snippet emits no diagnostic code, so the claim {wanted} cannot hold"
        )
        return Violation(where, info, detail)
    if wanted not in codes:
        detail = f"the snippet emits {', '.join(codes)}, not the claimed {wanted}"
        return Violation(where, info, detail)
    return None


def rustc_path(root: Path) -> str | None:
    """Resolve the rustc cargo would use: `rustup which rustc`, else PATH."""
    rustup = shutil.which("rustup")
    if rustup is not None:
        try:
            result = subprocess.run(
                [rustup, "which", "rustc"],
                capture_output=True,
                text=True,
                check=False,
                cwd=root,
            )
        except OSError:
            result = None
        if result is not None and result.returncode == 0:
            candidate = result.stdout.strip()
            if candidate and Path(candidate).is_file():
                return candidate
    return shutil.which("rustc")


def edition_of(root: Path) -> str:
    """Read the workspace's Rust edition from `Cargo.toml`, defaulting to 2024."""
    try:
        text = (root / "Cargo.toml").read_text(encoding="utf-8")
    except OSError:
        return "2024"
    match = EDITION_ROW.search(text)
    if match is None:
        return "2024"
    return str(match.group(1))


def cargo_rows(root: Path) -> list[ArtifactRow]:
    """Run `cargo check` over the workspace and return its JSON message rows."""
    try:
        result = subprocess.run(
            ["cargo", "check", "--workspace", "--locked", "--message-format=json"],
            capture_output=True,
            text=True,
            check=False,
            cwd=root,
        )
    except OSError as error:
        msg = f"cargo is not usable: {error}"
        raise CannotRunError(msg) from error
    if result.returncode != 0:
        tail = "\n".join(result.stderr.splitlines()[-20:])
        msg = (
            "`cargo check --workspace` failed, so no snippet can be compiled "
            f"against this tree:\n{tail}"
        )
        raise CannotRunError(msg)
    rows: list[ArtifactRow] = []
    for line in result.stdout.splitlines():
        try:
            rows.append(cast("ArtifactRow", json.loads(line)))
        except ValueError:
            continue
    return rows


def library_artifacts(
    rows: list[ArtifactRow],
) -> tuple[dict[str, str], dict[str, str], list[str]]:
    """Split the check's rows into the workspace crates, every crate and the dirs.

    `cargo check` rather than `cargo build`: the snippets are compiled with
    `--emit=metadata`, so metadata artifacts are exactly what they need and the
    gate does not pay for codegen to read a diagnostic.
    """
    externs: dict[str, str] = {}
    available: dict[str, str] = {}
    search: set[str] = set()
    for row in rows:
        if row.get("reason") != "compiler-artifact":
            continue
        target = row["target"]
        kinds = target["kind"]
        if "lib" not in kinds and "proc-macro" not in kinds:
            continue
        name = str(target["name"]).replace("-", "_")
        for filename in row["filenames"]:
            if not str(filename).endswith((".rmeta", ".so")):
                continue
            search.add(str(Path(filename).parent))
            available.setdefault(name, str(filename))
            if str(row["package_id"]).startswith("path+"):
                externs.setdefault(name, str(filename))
    if not externs:
        msg = (
            "`cargo check --workspace` reported no workspace library artifact, so "
            "no snippet could resolve a crate"
        )
        raise CannotRunError(msg)
    return externs, available, sorted(search)


def scratch_root() -> Path:
    """Return the approved scratch parent: `REPLEN_TEST_TMPDIR`, else the temp dir."""
    parent = Path(
        os.environ.get("REPLEN_TEST_TMPDIR") or Path(tempfile.gettempdir()) / "opencode"
    )
    parent.mkdir(parents=True, exist_ok=True)
    return parent


def fence_total(root: Path) -> int:
    """Count every `compile_fail` fence under `root/crates/*/src`."""
    return sum(len(snippets(path)) for path in (root / "crates").glob("*/src/**/*.rs"))


def run_check(root: Path) -> int:
    """Check the tree under `root` and answer with the gate's exit code."""
    if not (root / "crates").is_dir():
        print(f"compile_fail: no crates/ directory under {root}", file=sys.stderr)
        return EXIT_CANNOT_RUN
    rustc = rustc_path(root)
    if rustc is None:
        print(
            "compile_fail: no rustc: neither `rustup which rustc` nor PATH "
            "answers, so no snippet's diagnostic can be read",
            file=sys.stderr,
        )
        return EXIT_CANNOT_RUN
    try:
        externs, available, search = library_artifacts(cargo_rows(root))
        toolchain = Toolchain(rustc, externs, available, search, edition_of(root))
        with tempfile.TemporaryDirectory(
            prefix="compile_fail-", dir=scratch_root()
        ) as scratch:
            found = check(root, toolchain, Path(scratch))
    except CannotRunError as refusal:
        print(f"compile_fail: {refusal}", file=sys.stderr)
        return EXIT_CANNOT_RUN
    for violation in found:
        print(violation)
    total = fence_total(root)
    if found:
        print(
            f"compile_fail: {total} fence(s) checked, {len(found)} violation(s)",
            file=sys.stderr,
        )
        return EXIT_VIOLATION
    print(f"compile_fail: clean ({total} fence(s))")
    return EXIT_CLEAN


def write_fixture(root: Path, info: str, body: list[str], indent: int = 0) -> None:
    """Write a one-fence fixture crate under `root`.

    `indent` puts the fence and its body inside a markdown list item, which is
    the shape `crates/replen-roles/src/schema.rs` uses and the one where a reader's
    indentation and the compiler's differ if the fence's indent is not stripped.
    """
    path = root / "crates" / "fixture" / "src" / "lib.rs"
    path.parent.mkdir(parents=True, exist_ok=True)
    pad = " " * indent
    lines = ["//! A fixture crate.", "//!", f"//! {pad}```{info}"]
    lines += [f"//! {pad}{line}" if line else "//!" for line in body]
    lines.append(f"//! {pad}```")
    path.write_text("\n".join(lines) + "\n", encoding="utf-8")


# The snippets the self-test drives, and the codes they are known to emit.
EMITS_E0308 = ['fn main() { let number: i32 = "text"; }']
EMITS_E0277 = ["fn main() { fn needs<T: Copy>(_: T) {} needs(String::new()); }"]
EMITS_NOTHING = ["fn main() {}"]
EMITS_NO_CODE = ['fn main() { compile_error!("boom"); }']


class Case:
    """One self-test case: the fence it writes and the answer it must get.

    The fence is one tuple - its info string and its body - so the case's own
    name and its expectation are not crowded out by the two halves of a fence.
    """

    def __init__(
        self,
        name: str,
        fence: tuple[str, list[str]],
        want: list[list[str]],
        indent: int = 0,
        available: dict[str, str] | None = None,
    ) -> None:
        """Record one case: its name, its fence and the answer it must produce.

        `want` is one entry per expected violation, and each entry names the
        substrings that violation's message must carry. `indent` puts the fence
        inside a markdown list item. `available` is the crates a snippet may
        name and must be handed as `--extern`, which is what a case for the
        extern-discovery loop needs.
        """
        self.name = name
        self.info, self.body = fence
        self.want = want
        self.indent = indent
        self.available = available


def case(base: Path, spec: Case) -> int:
    """Run one self-test case; return 0 when the checker's answer matches it."""
    root = base / spec.name
    write_fixture(root, spec.info, spec.body, spec.indent)
    rustc = rustc_path(root)
    if rustc is None:
        print("FAIL  self-test: no rustc on this host", file=sys.stderr)
        return EXIT_VIOLATION
    scratch = base / (spec.name + "-scratch")
    scratch.mkdir()
    toolchain = Toolchain(rustc, {}, spec.available or {}, [], edition_of(root))
    try:
        found = check(root, toolchain, scratch)
    except CannotRunError as refusal:
        print(
            f"FAIL  {spec.name}: the checker could not run: {refusal}", file=sys.stderr
        )
        return EXIT_VIOLATION
    messages = [str(violation) for violation in found]
    if len(messages) != len(spec.want):
        print(
            f"FAIL  {spec.name}: expected {len(spec.want)} violation(s), got "
            f"{len(messages)}",
            file=sys.stderr,
        )
        for message in messages:
            print(f"      | {message}", file=sys.stderr)
        return EXIT_VIOLATION
    for needles, message in zip(spec.want, messages, strict=True):
        missing = [needle for needle in needles if needle not in message]
        if missing:
            print(
                f"FAIL  {spec.name}: the violation does not name "
                f"`{', '.join(missing)}`\n      | {message}",
                file=sys.stderr,
            )
            return EXIT_VIOLATION
    print(f"  {spec.name:<32} {len(messages)} violation(s), as expected")
    return EXIT_CLEAN


def child_status(argv: list[str], path_env: str) -> int:
    """Run this script as a child with a controlled PATH; return its exit code."""
    environment = dict(os.environ)
    environment["PATH"] = path_env
    result = subprocess.run(
        [sys.executable, str(Path(__file__).resolve()), *argv],
        capture_output=True,
        text=True,
        check=False,
        env=environment,
    )
    return result.returncode


def compile_dependency(base: Path) -> str:
    """Build a one-function crate the extern-discovery case can name."""
    source = base / "dep-src"
    source.mkdir(parents=True, exist_ok=True)
    path = source / "lib.rs"
    path.write_text("pub fn value() -> i32 {\n    1\n}\n", encoding="utf-8")
    artifact = source / "libfixture_dep.rmeta"
    rustc = rustc_path(base)
    if rustc is None:
        msg = "no rustc on this host"
        raise CannotRunError(msg)
    result = subprocess.run(
        [
            rustc,
            "--edition",
            "2024",
            "--crate-type",
            "lib",
            "--crate-name",
            "fixture_dep",
            "--emit=metadata",
            "-o",
            str(artifact),
            str(path),
        ],
        capture_output=True,
        text=True,
        check=False,
    )
    if result.returncode != 0:
        msg = f"the self-test dependency did not compile: {result.stderr}"
        raise CannotRunError(msg)
    return str(artifact)


def self_test() -> int:
    """Drive the checker against fixtures; return 0 only if every case holds."""
    base = Path(tempfile.mkdtemp(prefix="compile_fail-selftest-", dir=scratch_root()))
    status = EXIT_CLEAN
    try:
        status |= case(
            base, Case("right-code", ("compile_fail,E0308", EMITS_E0308), [])
        )
        status |= case(
            base,
            Case(
                "wrong-code", ("compile_fail,E0277", EMITS_E0308), [["E0277", "E0308"]]
            ),
        )
        status |= case(
            base,
            Case(
                "unannotated", ("compile_fail", EMITS_E0308), [["names no diagnostic"]]
            ),
        )
        status |= case(
            base,
            Case(
                "malformed-claim",
                ("compile_fail, E0308", EMITS_E0308),
                [["malformed claim"]],
            ),
        )
        # A claim with a tail is the third form by another door: a checker that
        # searched the info string instead of matching it whole would read the
        # code out of `compile_fail,E0308 extra` and pass it.
        status |= case(
            base,
            Case(
                "claim-with-tail",
                ("compile_fail,E0308 extra", EMITS_E0308),
                [["malformed claim"]],
            ),
        )
        # A fence whose snippet compiles must red: rustdoc would already fail it,
        # and a checker that read "no error" as "the claim holds" would pass it.
        status |= case(
            base,
            Case(
                "compiles", ("compile_fail,E0308", EMITS_NOTHING), [["no diagnostic"]]
            ),
        )
        status |= case(
            base,
            Case(
                "no-diagnostic",
                ("compile_fail,E0308", EMITS_NO_CODE),
                [["no diagnostic"]],
            ),
        )
        status |= case(
            base,
            Case(
                "membership", ("compile_fail,E0308", EMITS_E0277), [["E0277", "E0308"]]
            ),
        )
        # A fence indented inside a list item, whose only line is hidden. If the
        # fence's own indent is not stripped the hidden line keeps its spaces,
        # is compiled as `    # let ...`, and the snippet fails with a syntax
        # error that carries no diagnostic code - so the fence would be judged
        # on a failure it never named.
        status |= case(
            base,
            Case(
                "indented-fence",
                ("compile_fail,E0308", ['# let number: i32 = "text";']),
                [],
                indent=4,
            ),
        )
        # A snippet that names a crate outside the workspace: the checker must
        # hand that crate to the compiler. Without the pre-scan the only code is
        # E0433, and the case reds naming the wrong one.
        status |= case(
            base,
            Case(
                "extern-discovery",
                ("compile_fail,E0308", ["let _: String = fixture_dep::value();"]),
                [],
                available={"fixture_dep": compile_dependency(base)},
            ),
        )
        # The CLI's two refusals: a bare run, and a host with no toolchain.
        if child_status([], os.environ.get("PATH", "")) != EXIT_CANNOT_RUN:
            print("FAIL  cli-no-check: a bare run did not exit 2", file=sys.stderr)
            status |= EXIT_VIOLATION
        else:
            print(f"  {'cli-no-check':<32} exit 2")
        empty = base / "empty-path"
        empty.mkdir()
        refusal = child_status(
            ["--check", "--root", str(base / "right-code")], str(empty)
        )
        if refusal != EXIT_CANNOT_RUN:
            print(
                "FAIL  cli-no-toolchain: a host with no rustc did not exit 2",
                file=sys.stderr,
            )
            status |= EXIT_VIOLATION
        else:
            print(f"  {'cli-no-toolchain':<32} exit 2")
    finally:
        # A cleanup that cannot remove its fixture is a failure, not a shrug: a
        # silent one left thousands of directories behind once.
        try:
            shutil.rmtree(base)
        except OSError as error:
            print(
                f"FAIL  self-test fixture not removed: {base}: {error}",
                file=sys.stderr,
            )
            status |= EXIT_VIOLATION
    if status != EXIT_CLEAN:
        return EXIT_VIOLATION
    print("compile_fail self-test: every case holds")
    return EXIT_CLEAN


def main(argv: list[str] | None = None) -> int:
    """Check the fences, or drive the self-test; return the gate's exit code."""
    parser = argparse.ArgumentParser(
        description="Every compile_fail doctest names the diagnostic it emits."
    )
    parser.add_argument(
        "--check", action="store_true", help="check the tree under --root"
    )
    parser.add_argument(
        "--self-test", action="store_true", help="drive this script against fixtures"
    )
    parser.add_argument(
        "--root",
        type=Path,
        default=Path.cwd(),
        help="the tree to check (default: the current directory)",
    )
    options = parser.parse_args(argv)
    if options.self_test:
        return self_test()
    if not options.check:
        print(
            "compile_fail: nothing to do; pass --check to check a tree or "
            "--self-test to drive the fixtures",
            file=sys.stderr,
        )
        return EXIT_CANNOT_RUN
    return run_check(Path(options.root))


if __name__ == "__main__":
    sys.exit(main())
