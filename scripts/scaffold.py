#!/usr/bin/env python3
"""Generate the workspace crate skeleton.

This script exists so the layout is reproducible and reviewable: the crate
census is data, not one copy-pasted manifest per crate. Running it again on an
existing tree is a no-op for any crate whose files already exist, and it
refuses to overwrite a crate whose source has grown past the skeleton.

Why every crate exists before its first item: an item then edits its own
`crates/<name>/src/`, and two items can run in parallel without contending for
the workspace manifest. A crate that needs a new external dependency claims
`exclusive: [Cargo.toml, Cargo.lock]` so the coordinator serializes it.

Usage
    python3 scripts/scaffold.py             # create what is missing
    python3 scripts/scaffold.py --check     # report drift, change nothing
    python3 scripts/scaffold.py --self-test # prove the check on a fixture tree
    python3 scripts/scaffold.py --list      # print the census
"""

from __future__ import annotations

import argparse
import contextlib
import difflib
import functools
import io
import json
import operator
import os
import shutil
import sys
import tempfile
import tomllib
from dataclasses import dataclass
from pathlib import Path

EDITION = "2024"
RUST_VERSION = "1.100"

# The one crate that does not inherit the workspace lints, because applying a
# landlock ruleset is syscalls. It declares `unsafe_code = "deny"` itself and
# scripts/gates/offline.sh asserts the census has exactly one such crate.
UNSAFE_EXEMPT = "replen-sandbox-exec"

# `replen-sandbox-exec` cannot inherit `[workspace.lints]`, so it restates the
# strict clippy set R2.39 added; `docs/clippy.md` carries the reason for each
# row. The table belongs here rather than in the manifest because `manifest()`
# is what `--force` writes: before H8.11 the rows were hand-written, the
# generator emitted only `[lints.rust]`, and a `--force` run would have erased
# the whole clippy table while `--check` stayed green. The render check now
# compares the checked-in manifest against this table byte for byte.
UNSAFE_EXEMPT_CLIPPY = (
    ("use_self", "allow", 1),
    ("missing_const_for_fn", "allow", 1),
    ("must_use_candidate", "allow", 1),
    ("unnecessary_wraps", "allow", 1),
    ("pedantic", "warn", -1),
    ("nursery", "warn", -1),
)

# The workspace directory's name. H8.115e flips this value in the same commit
# that renames the tree; every file below lives under it. The runtime resolver
# (`scripts/coord/workspace.py`) is what reads a checkout, because the flip can
# happen under a running process; this constant is the census's declared name.
WORKSPACE_DIR = ".replen"

# The member roots the census expects the root `Cargo.toml` to glob
# (`members = ["crates/*", "benches/*"]`). The layout check scans every one of
# them, so a crate directory under a member root is a drift when the census has
# no row for it - including a root the census declares nothing in yet. `benches/`
# was added by H8.5 for the performance crate, and the check that only knew
# `crates/` could not see a second bench crate appear beside it.
#
# This constant is **checked, not trusted**: `workspace_member_roots` parses
# `[workspace].members` from the root manifest, the scan follows what the
# manifest declares, and a divergence between the two is drift. A hand-kept list
# was the same blindness one level out - adding `tools/*` to `Cargo.toml` and
# planting `tools/zzz-unregistered/` stayed green, because nothing read the
# manifest at all. Editing the manifest to add a root is therefore a change to
# this file as well, which is the census discipline the crate set already has.
WORKSPACE_MEMBER_ROOTS = ("crates",)

# Every `*.toml` under the workspace directory has exactly one owner, and this
# is the only place that is written down.
#
# `replen-config` reads those files as settings layers and refuses an unknown key,
# which is the right default: a mistyped setting must fail loudly. The cost is
# that a file another crate owns is parsed as settings and refused for keys that
# are correct in its own schema. `FOREIGN` in `crates/replen-config/src/resolve.rs`
# is the skip list, and it is hand-maintained - so a new settings file lands,
# the gate goes red with `unknown key '<something>'`, and the person reading it
# has no reason to guess the fix is one line in another crate. That happened to
# K3.11 for labels and was about to happen to X7.1 for addons.
#
# This table is the census for those files, and `scripts/gates/ownership.py`
# holds `FOREIGN` and the directory to it. An entry may be declared before its
# file exists: a crate shipping `<name>.toml` in the workspace does so in its
# own item, and the census is written when the decision is made, not when the
# file appears.
WORKSPACE_FILES: dict[str, str] = {
    "workspace.toml": "replen-config",
    "tools.toml": "replen-config",
    "projects.toml": "replen-workspace",
    "labels.toml": "replen-labels",
    "addons.toml": "replen-addons",
    "coverage.toml": "replen-coverage",
    "environments.toml": "replen-daemon",
    "repl-mcp.toml": "replen-repl-mcp",
}


@dataclass(frozen=True)
class Crate:
    """One crate the census declares: its name, summary, kind and edges."""

    name: str
    summary: str
    kind: str = "lib"  # "lib" | "bin"
    bin_name: str | None = None
    deps: tuple[str, ...] = ()
    internal: tuple[str, ...] = ()
    # Test-only dependencies. Separate from `deps` because they must land in a
    # `[dev-dependencies]` section: a crate that linked its test fixtures into a
    # release binary would ship a fake provider and a fake clock.
    #
    # They are part of the census for the same reason `deps` is. `--force`
    # rewrites every manifest from this table, so a section written by hand is a
    # section `--force` erases. That is not hypothetical: F0.13 added eleven
    # `replen-testkit` dev-dependencies by hand, and one `--force` run in the
    # coordinator's worktree deleted all eleven without `--check` noticing.
    #
    # A consequence worth stating once, here: `--force` also drops any comment a
    # person wrote inside a manifest, because a generated file has no memory of
    # one. So the *reason* for a dependency belongs in this table, beside the row
    # that declares it, and never in the manifest it generates.
    dev: tuple[str, ...] = ()
    dev_workspace: tuple[str, ...] = ()
    # Dependencies pinned in the crate's own manifest instead of inherited from
    # `[workspace.dependencies]`. The body is TOML written verbatim, so a pin
    # carries its version, its `default-features` and its features in the
    # census rather than in a manifest `--force` would erase. The first is
    # `wasmtime`: the host's engine is a major-version ABI and the item that
    # adds it owns the crate's manifest and the lock, not the root manifest.
    pinned: tuple[tuple[str, str], ...] = ()
    pinned_dev: tuple[tuple[str, str], ...] = ()
    # The workspace root this crate lives under. `crates/` until H8.5, when
    # `Cargo.toml` gained a second member root and `benches/replen-perf` was
    # hand-written: the layout check scanned `crates/` only, so a hand-added
    # bench crate was invisible to it and `--check` stayed green. The root is
    # data here for the same reason the crate set is.
    root: str = "crates"
    # The crate's `[[bench]]` targets, each with `harness = false`: the bench
    # crate is its own program (it measures, compares and exits), not a
    # `#[bench]` function libtest collects. `--force` writes these, so a target
    # added by hand is a target the generator would erase.
    benches: tuple[str, ...] = ()


CRATES: tuple[Crate, ...] = (
    # --- foundation
    Crate(
        "replen-core",
        "Identifiers, versions and the shared vocabulary.",
        deps=("serde",),
    ),
    # `serde_json` is the wire form the record has to round-trip, and
    # `replen-testkit` writes the artifact to a real directory in the test that
    # proves the inline path reaches the file it names. Both were hand-added to
    # the manifest and missing from this row, so a `--force` would have erased
    # them and broken the crate.
    Crate(
        "replen-errors",
        "The error taxonomy and its model-facing formatting.",
        deps=("serde", "serde_json", "thiserror"),
        internal=("replen-core",),
        dev=("replen-testkit",),
    ),
    # `blake3` is the trust pin: a cryptographic digest of a checkout
    # document's bytes, distinct from the FNV change signal the layer writer
    # uses. A value a checkout can collide is not a trust boundary.
    Crate(
        "replen-config",
        "Layered configuration with provenance and `explain`.",
        deps=("serde", "serde_json", "toml", "blake3"),
        internal=("replen-core", "replen-errors", "replen-permissions"),
        dev=("replen-testkit",),
    ),
    Crate(
        "replen-proto",
        "The client protocol: JSON-RPC methods and events.",
        deps=("serde", "serde_json"),
        internal=("replen-core", "replen-errors"),
    ),
    Crate(
        "replen-events",
        "The event vocabulary, one type per fact.",
        deps=("serde",),
        internal=("replen-core",),
    ),
    Crate(
        "replen-store",
        "The append-only event store, projections and replay.",
        deps=("serde", "rusqlite"),
        internal=("replen-core", "replen-events", "replen-errors"),
        dev=("replen-testkit",),
    ),
    Crate(
        "replen-policy",
        "Policies: the rung ladder before any model is asked.",
        deps=("serde",),
        internal=("replen-core",),
    ),
    Crate(
        "replen-decide",
        "Decision requests, proposals and their validator.",
        deps=("serde", "serde_json"),
        internal=("replen-core", "replen-policy", "replen-errors"),
    ),
    Crate(
        "replen-secrets",
        "Credential resolution, zeroization and redaction.",
        deps=("zeroize", "secrecy"),
        internal=("replen-core", "replen-errors"),
        dev=("replen-testkit",),
    ),
    Crate(
        "replen-permissions",
        "Actions, resources, scopes and rule resolution.",
        deps=("serde",),
        internal=("replen-core", "replen-errors"),
        dev=("replen-testkit",),
    ),
    # --- model loop
    # The adapter does not own an HTTP client, but this crate now carries the
    # one transport that sends through `replen-net` (R2.15): the census names the
    # edge so a `--force` regeneration cannot drop it, and so nobody reads the
    # adapters and concludes this crate has no socket. `replen-testkit` is a dev
    # dependency because the transport is proved against a listener on
    # loopback, and a fixture outside `/tmp/opencode` is the leak the tempdir
    # gate exists to stop.
    Crate(
        "replen-provider",
        "The provider trait and its adapters.",
        deps=("serde", "serde_json"),
        internal=("replen-core", "replen-errors", "replen-net"),
        dev=("replen-testkit",),
    ),
    Crate(
        "replen-routing",
        "Model selection from criteria, with a recorded reason.",
        deps=("serde",),
        internal=(
            "replen-core",
            "replen-errors",
            "replen-config",
            "replen-provider",
            "replen-budget",
        ),
    ),
    Crate(
        "replen-budget",
        "Work credits: reserve, settle, refund.",
        deps=("serde",),
        internal=("replen-core", "replen-errors"),
    ),
    # The loop compiles the request it sends (P1.19), so it links the compiler:
    # until it did, the budget, the cache boundary and compaction were all
    # reachable and nothing reached them. It links `replen-secrets` for the same
    # item's other half - the summarization request is the one request whose
    # bytes the loop owns, and SPEC.md 7.2's filter runs on every outbound
    # string. `replen-events` is deliberately not a dependency at all: the loop
    # produces the facts and `replen-cli` writes them, so the vocabulary's spelling
    # lives in the crate that appends and the record here is `replen-context`'s
    # `Boundary`, field for field what the event carries.
    Crate(
        "replen-agent",
        "The turn loop: stream, tools, cancel, retry.",
        deps=("serde_json",),
        internal=(
            "replen-core",
            "replen-provider",
            "replen-errors",
            "replen-budget",
            "replen-context",
            "replen-secrets",
        ),
    ),
    # The compiler emits the request the loop sends, so it links the crate that
    # defines one: `Message`, `Role` and `CacheBreakpoint` are `replen-provider`'s
    # types, and a second copy of them here would be a second wire format. The
    # dependency points one way - `replen-provider` does not know the compiler
    # exists - because the compiler is the caller and the provider is the seam.
    Crate(
        "replen-context",
        "The context compiler and its section budgets.",
        internal=("replen-core", "replen-errors", "replen-provider"),
    ),
    Crate(
        "replen-session",
        "Session state as a projection, and resume.",
        internal=("replen-core", "replen-store", "replen-events"),
    ),
    # --- repl and tools
    # `replen-bridge` and `replen-kernel` because a capability's schema is the one
    # declaration the descriptor, the argument check and the stub come from
    # (R2.5); `ignore` is ripgrep's walker, the only implementation of gitignore
    # semantics this tree accepts; `blake3` is the content hash a result carries.
    # The grep trio and `ast-grep-core` are the search half of R2.5, and the
    # grammars are the ones the code graph already parses with - a pattern
    # search that used a second grammar set would disagree with the graph about
    # what a file contains. `replen-net` is declared because `ai.http` is the first
    # consumer of the HTTP client (R2.14): a boundary whose only caller is its
    # own test suite is a boundary nothing has crossed. `replen-secrets` is declared
    # for the same surface's answer: the client's redaction covers a refusal, but
    # a response header is an ordinary answer, so `ai.http` carries its own
    # `Redactor` and registers a resolved credential with it. `replen-extract` and
    # `replen-workspace` are R2.5c's: the write path names a written file's
    # language from the extractor's extension table and the project registry's
    # declared languages, and a second copy of either table in this crate is
    # the drift the formatter table exists to avoid. `replen-lsp` is X7.7b's: the
    # write path asks the one language-server client what the bytes it just
    # wrote broke, and a second client would be a second backend lifecycle - a
    # diagnostic that starts a server the idle reaper just stopped. `replen-mcp` is
    # R2.12's: `ai.mcp` declares the client's catalog, one schema on demand and
    # one gated call, and the two adapters the client's seams need - `Gate` over
    # the broker and `SecretBroker` over the secret store - live in the crate that
    # already holds both, because a trait and a type from two other crates cannot
    # be joined by an `impl` in a third.
    Crate(
        "replen-tools",
        "Native capabilities behind the `ai` bridge.",
        deps=(
            "serde",
            "serde_json",
            "ignore",
            "blake3",
            "grep-matcher",
            "grep-regex",
            "grep-searcher",
            "ast-grep-core",
            "gix",
            "tree-sitter",
            "tree-sitter-bash",
            "tree-sitter-cpp",
            "tree-sitter-json",
            "tree-sitter-python",
            "tree-sitter-rust",
            "tree-sitter-typescript",
        ),
        internal=(
            "replen-core",
            "replen-errors",
            "replen-permissions",
            "replen-net",
            "replen-secrets",
            "replen-kernel",
            "replen-bridge",
            "replen-shell",
            "replen-extract",
            "replen-workspace",
            "replen-lsp",
            "replen-mcp",
        ),
        dev=("replen-testkit",),
    ),
    # The parser parses with the grammar bash itself is generated from (R2.6),
    # so the two rows are the parser and the language, not a convenience: a
    # second shell grammar would decide where a command ends differently from
    # the shell that runs it. `replen-testkit` is the scratch directory the symlink
    # fixtures are built in: a link to a shell is a shell, and only a real link
    # can prove that the check resolves one.
    Crate(
        "replen-shell",
        "The shell parser: what the shell will actually run.",
        deps=("tree-sitter", "tree-sitter-bash"),
        internal=("replen-core", "replen-errors"),
        dev=("replen-testkit",),
    ),
    # `nix::libc` is the open flags the client uses to inspect a directory
    # without following a symlink (`O_DIRECTORY`, `O_CLOEXEC`, `O_NOFOLLOW` in
    # `crates/replen-net/src/client.rs`). It was hand-added to the manifest with no
    # census row, which is the case this row fixes: `--force` would have erased
    # it, and the manifest is the truth about what the crate links.
    Crate(
        "replen-net",
        "HTTP with host policy, SSRF protection and redaction.",
        deps=("reqwest", "url", "nix"),
        internal=(
            "replen-core",
            "replen-errors",
            "replen-permissions",
            "replen-secrets",
        ),
        dev=("replen-testkit",),
    ),
    Crate(
        "replen-kernel",
        "The CPython supervisor, protocol and artifacts.",
        deps=("serde", "serde_json", "nix"),
        internal=("replen-core", "replen-errors"),
        dev=("replen-testkit",),
    ),
    # The profile and wire-format tests build their fixtures under
    # `replen_testkit::TempDir` (`tests/profile.rs`, `tests/wire.rs`), so the dev
    # row is what the manifest says. It was hand-added with no census row; this
    # row is the census that makes `--force` preserve it.
    Crate(
        "replen-sandbox",
        "Sandbox profiles: landlock, grants, network modes.",
        internal=("replen-core", "replen-errors"),
        dev=("replen-testkit",),
    ),
    # The launcher deliberately links no library at run time; its tests do:
    # `replen-testkit` supplies the approved fixture root, and `replen-sandbox` is the
    # text `Profile::launcher_args` writes, which the argv parser is proved
    # against field for field. Both are dev-only because a binary that linked
    # either would trust the crate it confines.
    Crate(
        "replen-sandbox-exec",
        "Applies a landlock ruleset, then execs.",
        kind="bin",
        bin_name="replen-sandbox-exec",
        dev=("replen-testkit", "replen-sandbox"),
    ),
    # `replen-labels` and `replen-embed` are here because `labels.suggest` is declared
    # in `capabilities.rs`: the stub generator reads `Bridge::new()`, so a
    # capability declared only by a builder another crate calls would have no
    # generated stub and would answer `tool.unknown` from Python.
    #
    # `replen-knowledge` is a *dev*-dependency and the direction is the opposite
    # one on purpose: `replen-knowledge` depends on this crate for `NativeHandler`,
    # so a normal dependency would be a cycle. `ai.knowledge` is generated by
    # `examples/generate_stubs.rs` and compared by `tests/stub_drift.rs`, and
    # both compose `replen_knowledge::tools::declare` through
    # `capabilities::stub_bridge` before they write or compare a stub.
    # `replen-graph` is the same section for one test: the generated stub is proved
    # against a fixture graph, and a graph this crate cannot build would make the
    # stub test assert an empty answer.
    Crate(
        "replen-bridge",
        "The typed RPC between Python and Rust.",
        deps=("serde", "serde_json"),
        internal=(
            "replen-core",
            "replen-errors",
            "replen-kernel",
            "replen-labels",
            "replen-embed",
        ),
        dev=(
            "replen-testkit",
            "replen-graph",
            "replen-knowledge",
            "replen-research",
        ),
    ),
    # --- knowledge
    Crate(
        "replen-workspace",
        "The workspace manifest and project registry.",
        deps=("serde", "toml"),
        internal=("replen-core", "replen-errors"),
        # The registry fixtures run through `replen_testkit::TempDir`: the shared
        # root honours `REPLEN_TEST_TMPDIR` and a failed removal raises instead of
        # leaking, which is the rule F0.13 exists for. Test-only, so it stays
        # out of the release binary.
        dev=("replen-testkit",),
    ),
    # `replen-plan` is the one glob grammar: scope seeding asks whether a declared
    # glob names a node's path, and a second matcher here is the copy A6.11e
    # retired. The edge points graph -> plan; plan does not know the graph.
    Crate(
        "replen-graph",
        "The derived code graph: schema, queries, labels.",
        deps=("serde", "rusqlite"),
        internal=("replen-core", "replen-errors", "replen-plan"),
        dev=("replen-testkit",),
    ),
    # `replen-extract` is here because the indexer is the only writer of the code
    # tier and the extractor is the only producer of its approximate rows: the
    # `Extractor` seam in `crates/replen-index/src/extract.rs` is implemented over
    # `replen_extract::Outline`, and without that adapter a real index produced no
    # test nodes at all. The dependency points down the pipeline (index reads
    # extraction), never back.
    Crate(
        "replen-index",
        "Discovery, watching and incremental indexing.",
        deps=("blake3", "ignore", "notify", "notify-debouncer-full"),
        internal=(
            "replen-core",
            "replen-graph",
            "replen-errors",
            "replen-workspace",
            "replen-extract",
        ),
        dev=("replen-testkit",),
    ),
    # One grammar per language, in the order the extractor tries them. The
    # grammar versions are recorded in `crates/replen-extract/src/language.rs` and
    # a test holds that table to `Cargo.lock`, because a grammar bump changes
    # every golden outline and must be a deliberate commit.
    Crate(
        "replen-extract",
        "Tree-sitter extraction, the approximate tier.",
        deps=(
            "tree-sitter",
            "tree-sitter-bash",
            "tree-sitter-cpp",
            "tree-sitter-glsl",
            "tree-sitter-json",
            "tree-sitter-luau",
            "tree-sitter-python",
            "tree-sitter-rust",
            "tree-sitter-typescript",
        ),
        internal=("replen-core", "replen-graph", "replen-errors"),
        # `replen-scip` is here because the property K3.4b exists for is that the
        # two tiers land on one row per overload, and only the real importer
        # over a recorded index can prove it. Cloning the approximate draft
        # and marking it precise cannot fail, because the clone inherits the
        # key. The dependency points backwards only in this section: `replen-scip`
        # depends on `replen-extract` at run time through nothing, and its own
        # test target already dev-depends on this crate.
        #
        # `replen-testkit` is here because the integration test builds a fixture
        # workspace and must create it under the shared root
        # (`replen_testkit::tempdir`), which is the one place in the tree allowed
        # to name the process temporary directory; a local copy of that rule
        # is what `scripts/gates/tmpdir.py` exists to refuse.
        dev=("replen-scip", "replen-testkit"),
    ),
    Crate(
        "replen-scip",
        "SCIP indexes, the precise tier.",
        deps=("scip", "protobuf", "nix"),
        internal=("replen-core", "replen-graph", "replen-errors"),
        # `replen-extract` is here because the identity agreement test runs the
        # real approximate tier over the same fixture the recorded index
        # covers: the property is "both tiers produce one row", and only the
        # real extractor can prove it. `replen-testkit` supplies the scratch
        # directory the fixture is written to.
        dev=("replen-extract", "replen-testkit"),
    ),
    Crate(
        "replen-resolve",
        "Name resolution, confidence and ambiguity.",
        internal=("replen-core", "replen-graph", "replen-errors"),
    ),
    Crate(
        "replen-knowledge",
        "Retrieval: fusion, budgets and provenance.",
        deps=("serde", "serde_json"),
        # V4.5's section leg reads the vault's own headings: `replen-vault` is
        # the one parser and the one slug function, and a second heading
        # scanner here would address sections with an anchor
        # `NoteIndex::section` cannot resolve. The manifest is generated, so
        # the reason lives in this table and not in the file it writes.
        #
        # `replen-bridge` is the capability seam (K3.10): the `ai.knowledge`
        # namespace is a set of `CapabilitySchema`s and handlers, and the
        # handler's argument and refusal types are that crate's. `replen-kernel`
        # is here for the same reason - the handler signature is the kernel's
        # `CallContext` - and `replen-permissions` is the policy the namespace
        # asks before it reads (`knowledge.read`). None of the three writes
        # the graph, so none of them makes this crate a second indexer.
        #
        # `replen-labels` is the registry itself (H8.67). The public-audience
        # filter read a literal copy of the registry's `audience` facet name
        # until K3.12b renamed the facet and left the copy behind, so a public
        # query refused every note. Deriving the name from
        # `Facet::Audience.tag()` is the fix, and it costs this one edge.
        internal=(
            "replen-core",
            "replen-graph",
            "replen-errors",
            "replen-labels",
            "replen-vault",
            "replen-bridge",
            "replen-kernel",
            "replen-permissions",
        ),
        # The golden retrieval corpus runs the real extractor over the
        # committed fixtures and writes the outlines to a graph, so the test
        # target needs both halves of the pipeline. `serde_json` reads
        # `queries.jsonl` and writes the baseline; it is a normal dependency
        # (the capability answers are JSON), so a dev-dependency entry here
        # would be written twice by `--force` and seen by nothing, because
        # `--check` compares substrings.
        dev=("replen-extract", "replen-testkit"),
    ),
    Crate(
        "replen-labels",
        "The label registry and the semantic router.",
        deps=("serde",),
        internal=(
            "replen-core",
            "replen-graph",
            "replen-errors",
            "replen-embed",
        ),
    ),
    Crate(
        "replen-embed",
        "Pinned local embeddings and their cache.",
        internal=("replen-core", "replen-errors"),
    ),
    Crate(
        "replen-vault",
        "The Obsidian vault: parse, index, write, export.",
        deps=("serde",),
        # The index asks the curated registry whether a tag is a canonical
        # label or a proposal, so the vault depends on `replen-labels` rather
        # than restating the vocabulary. This edge was added by hand when
        # V4.3 landed and `--force` would have erased it; the census is
        # where a generated manifest's edges are decided.
        #
        # V4.12's disk store asks the permission broker before it writes, and
        # its tests build their fixture under `replen-testkit`'s approved root.
        internal=(
            "replen-core",
            "replen-graph",
            "replen-errors",
            "replen-labels",
            "replen-permissions",
        ),
        dev=("replen-testkit",),
    ),
    # The `ai.vault` capability surface, in a crate of its own because neither
    # neighbour may own it: `replen-bridge` would make every `replen-tools` consumer
    # link `replen-vault`, and `replen-vault` deliberately does not link
    # `replen-bridge`. The adapter was a module of the daemon binary until A6.40,
    # which is why `replen run` answered `tool.unknown` for the namespace; here
    # both entry points call the one `declare_workspace`. `serde_json` is the
    # argument and result form, `replen-kernel` the handler signature and
    # `replen-permissions` the broker whose policies the authority is built from.
    # `replen-testkit` is the fixture root the eight tests build their vaults
    # under.
    Crate(
        "replen-vault-tools",
        "The `ai.vault` annotation capabilities, over the vault's disk store.",
        deps=("serde_json",),
        internal=(
            "replen-vault",
            "replen-bridge",
            "replen-kernel",
            "replen-permissions",
        ),
        dev=("replen-testkit",),
    ),
    # `replen-plan` is the path matcher: a coverage path selector asks
    # `replen_plan::matches` the same question a scope asks, so the grammar is the
    # plan's and not a third dialect (A6.11f).
    Crate(
        "replen-coverage",
        "Claims, semantic hashes, statuses and the lockfile.",
        deps=("blake3", "serde", "serde_json"),
        internal=(
            "replen-core",
            "replen-graph",
            "replen-vault",
            "replen-errors",
            "replen-plan",
        ),
        # The report fixtures live under the shared testkit root, so a host that
        # moves `REPLEN_TEST_TMPDIR` moves them too. Test-only.
        dev=("replen-testkit",),
    ),
    # The dependency documentation ingester (K3.14). ADR-0010 makes its output
    # derived and disposable: it writes under the workspace's `index/` and
    # never into git.
    # `toml` reads Cargo.lock, `blake3` is the content hash per document,
    # `rusqlite` reads use sites out of the code graph through `replen-graph`'s
    # reader, and `replen-scip` parses the symbol strings the graph stores instead
    # of a second copy of the descriptor grammar. `zstd` decodes the frame
    # docs.rs serves the rustdoc JSON in (`content-type: application/zstd`).
    # `replen-net` is the one HTTP path: it is a dependency here and
    # `NetTransport` is its first caller, so this crate carries the client's
    # bytes and never a second client.
    Crate(
        "replen-docs",
        "Dependency documentation: lockfile, ingester, staleness.",
        deps=("serde", "serde_json", "toml", "blake3", "rusqlite", "zstd"),
        internal=("replen-graph", "replen-scip", "replen-net"),
        dev=("replen-testkit",),
    ),
    Crate(
        "replen-canvas",
        "JSON Canvas export of the graph.",
        deps=("serde", "serde_json"),
        internal=("replen-core", "replen-graph"),
    ),
    # --- skills
    # `blake3` is the content hash a cell's source is registered under, and the
    # two tree-sitter crates are the Python reader `session_source` is built on:
    # the session fold parses a cell's source itself, because the process that
    # defined the function is gone by the time anyone asks. `replen-events` is the
    # vocabulary the fold reads. Every one of the four was added by S5.9, and
    # this row is the census: a `--force` run rewrites the manifest from it, so a
    # dependency declared only in `Cargo.toml` is a dependency `--force` erases.
    Crate(
        "replen-skills",
        "The SKILL.toml catalog, overlays and clean room.",
        deps=("serde", "toml", "blake3", "tree-sitter", "tree-sitter-python"),
        internal=("replen-core", "replen-errors", "replen-events"),
        dev=("replen-testkit",),
    ),
    Crate(
        "replen-instructions",
        "AGENTS.md import and instruction precedence.",
        deps=("serde",),
        internal=("replen-core", "replen-errors"),
    ),
    # --- orchestration
    Crate(
        "replen-plan",
        "The plan store, its schema and validation.",
        deps=("serde", "toml"),
        internal=("replen-core", "replen-errors"),
        dev=("replen-testkit",),
    ),
    Crate(
        "replen-orchestrator",
        "The transition table and the stuck detector.",
        internal=(
            "replen-core",
            "replen-plan",
            "replen-decide",
            "replen-errors",
        ),
    ),
    # A delegate dispatches under a role grant and records the role it ran
    # under, which is `replen-roles`; its vocabulary test reads the broker's
    # action names, which is `replen-permissions` and test-only for this crate.
    Crate(
        "replen-delegates",
        "Child runs, their kernels and their briefs.",
        internal=(
            "replen-core",
            "replen-kernel",
            "replen-errors",
            "replen-roles",
        ),
        dev=("replen-permissions", "replen-testkit"),
    ),
    Crate(
        "replen-git",
        "Lanes: worktrees, branches and commit policy.",
        internal=("replen-core", "replen-errors"),
        dev=("replen-testkit",),
    ),
    Crate(
        "replen-merge",
        "The merge queue and its conflict handling.",
        internal=("replen-core", "replen-git", "replen-errors"),
        dev=("replen-testkit",),
    ),
    Crate(
        "replen-scheduler",
        "Readiness, conflicts, slots and reservations.",
        internal=(
            "replen-core",
            "replen-plan",
            "replen-budget",
            "replen-graph",
        ),
    ),
    Crate(
        "replen-roles",
        "Role authority, allowlists and output schemas.",
        deps=("serde", "serde_json"),
        internal=("replen-core", "replen-errors"),
    ),
    # `replen-roles` decides which roles may ask the user, and this crate's ask
    # door is built on that one table rather than a copy of it: a second table
    # is a second answer to "may an implementer ask", and the two would drift.
    # `serde_json` is the ACP payloads and the durable event body. The restart
    # test writes its log under `/tmp/opencode`, so it needs the fixture crate.
    Crate(
        "replen-questions",
        "Questions, triage and policy auto-answers.",
        deps=("serde", "serde_json"),
        internal=("replen-core", "replen-errors", "replen-roles"),
        dev=("replen-testkit",),
    ),
    Crate(
        "replen-coord",
        "The coordinator's own deterministic helpers.",
        internal=(
            "replen-core",
            "replen-plan",
            "replen-scheduler",
            "replen-graph",
            "replen-errors",
        ),
        dev=("replen-testkit",),
    ),
    # --- extension
    Crate(
        "replen-addons",
        "The addon registry, capabilities and hooks.",
        deps=("serde", "toml"),
        internal=("replen-core", "replen-errors"),
        dev=("replen-testkit",),
    ),
    # The host's engine. `wasmtime` is pinned in this crate's manifest rather
    # than inherited from the root because the component model, fuel, epoch
    # interruption and the store limits are one major-version ABI; the item
    # that adds it owns this manifest and `Cargo.lock`, and the root manifest is
    # not in its scope. Default features are off for the same reason: the
    # defaults pull a cache, a profiler, an async runtime and every GC flavour,
    # and the host uses none of them. `wat` stays on so a component can be
    # handed in as text while developing a fixture; the checked-in test
    # components are binaries whose guest source is under `tests/guests/`.
    Crate(
        "replen-wasm",
        "The WASM component host and its host functions.",
        dev=("replen-testkit",),
        pinned=(
            (
                "wasmtime",
                (
                    '{ version = "=51.0.0", default-features = false, '
                    'features = ["component-model", "cranelift", "runtime", '
                    '"std", "wat"] }'
                ),
            ),
        ),
        internal=("replen-core", "replen-addons", "replen-errors"),
    ),
    # `replen-testkit` is a dev-dependency for `executable::install` alone: the
    # stdio fixtures install a launcher that a test then executes, and writing
    # that launcher with `fs::write` holds the executed inode open for writing
    # in this process - a window a sibling test thread's `fork` inherits, and
    # an inherited writer makes the `execve` fail with `ETXTBSY`. That is the
    # H8.14 defect, and this row is what keeps the fix from being erased by the
    # next `--force`.
    #
    # X7.5b declares the four edges its seams bind. X7.5 left `Gate`,
    # `Exchange`, `SecretBroker` and the launcher as traits with no
    # implementation, on the argument that a census edge is a plan amendment.
    # The amendment is this row: `replen-permissions` answers the question,
    # `replen-net` is the one HTTP client (R2.7), `replen-secrets` resolves the
    # credential, and `replen-sandbox` names the launcher. Each is an adapter in
    # *this* crate rather than in `replen-tools`, because `Gate`, `Exchange` and
    # `SecretBroker` are local types here: `impl Gate for Broker` is legal in
    # the crate that declares `Gate`, and a second home for the adapter is the
    # second answer this crate exists to avoid. `replen-tools` keeps the surface
    # and re-exports the two adapters it used to own.
    #
    # `nix` is `killpg`, and `zeroize` is the credential's buffer: `SPEC.md` 7.2
    # requires zeroization, `replen-secrets` gets it from `secrecy`, and the header
    # this crate builds from a resolved value needs the same guarantee. A
    # hand-written `Drop` with a volatile write is `unsafe_code = "forbid"`.
    Crate(
        "replen-mcp",
        "The MCP client and server adapters.",
        deps=("serde", "serde_json", "nix", "zeroize"),
        dev=("replen-testkit",),
        internal=(
            "replen-core",
            "replen-errors",
            "replen-net",
            "replen-permissions",
            "replen-sandbox",
            "replen-secrets",
        ),
    ),
    # The LSP client (X7.7): `serde_json` is the JSON-RPC frame and the
    # surface payloads, `toml` parses the registry layers, and `replen-config` is
    # the trust record a workspace `lsp.toml` entry must pass before its
    # command runs. `replen-bridge` and `replen-kernel` are the capability seam; the
    # adapter renders the same schema table an MCP client discovers.
    Crate(
        "replen-lsp",
        "Language servers: sessions, backends, diagnostics.",
        deps=("serde", "serde_json", "toml"),
        internal=(
            "replen-bridge",
            "replen-config",
            "replen-core",
            "replen-errors",
            "replen-kernel",
        ),
        dev=("replen-testkit",),
    ),
    # `replen-net` is the one outbound HTTP client (R2.7), and X7.8 makes this
    # crate its consumer: the reference server's `curl` shell-out is dropped, so
    # the transport edge is real rather than a comment asserting a property.
    # `replen-bridge` and `replen-kernel` are the capability seam - `ai.research` is a
    # set of `CapabilitySchema`s and handlers, and the handler's argument and
    # refusal types are theirs. `replen-testkit` is a dev-dependency because the
    # store and the namespace build their fixtures under its approved root, and
    # the transport test scripts an `replen-net` `Transport` there.
    # `replen-permissions` is the edge that keeps one containment rule: the store
    # and the body-artifact writer both ask `PathResource::normalize` whether a
    # path resolves inside the workspace, and `require_single_name` whether a
    # file is one name for one inode. This crate resolved both itself once, and
    # its answer disagreed with the tree's about a dangling link.
    Crate(
        "replen-research",
        "Keyless paper and citation lookup.",
        deps=("serde", "serde_json"),
        internal=(
            "replen-core",
            "replen-net",
            "replen-permissions",
            "replen-bridge",
            "replen-kernel",
        ),
        dev=("replen-testkit",),
    ),
    # The application adapters (A6.31). One protocol, and the desktop is its
    # first adapter: the browser (A6.33) and the game engine (A6.35) are further
    # adapters under this crate rather than further designs, which is why the
    # trait and the target registry live here and not in a per-application
    # crate.
    #
    # `replen-proto` is the one wire contract, and the edge is the item: the
    # adapter's `hello`, `describe`, `inspect`, `act`, `observe`, `step`,
    # `snapshot` and `wait_for` types are `replen_proto::app`'s, so the client hop
    # and the adapter hop speak one vocabulary. A second dialect for the
    # adapter hop would be the second protocol the repo profile forbids, and a
    # copy of the types here would be that dialect one refactor later.
    #
    # `blake3` is the digest an artifact carries: a screenshot is named by a
    # path and a content hash, never by bytes in a frame. `replen-testkit` is a
    # dev-dependency because the artifact sink and the cassette replay write
    # under the approved temp root, and a fixture inside the checkout is the
    # leak that root exists to prevent.
    Crate(
        "replen-app",
        "The application adapter protocol, and the desktop adapter.",
        deps=("serde", "serde_json", "blake3"),
        internal=("replen-core", "replen-proto"),
        dev=("replen-testkit",),
    ),
    Crate(
        "replen-client",
        "The client that speaks the daemon protocol.",
        deps=("serde", "serde_json", "nix"),
        internal=("replen-core", "replen-config", "replen-proto"),
        dev=("replen-testkit",),
    ),
    # H9.2a: the per-command facts are a projection over the event log, so the
    # crate reads `replen_events::Event` rather than a second copy of the
    # vocabulary. It takes no store, no clock and no network: the log it is
    # handed is the whole input.
    #
    # `serde` is deliberately not declared. H8.3 decided the shape: the crate
    # renders its own document by hand in `src/export.rs`, over the canonical
    # `replen_events::Json` this crate already depends on, versioned `replen.cost/1`.
    # A derive would be a second encoder for a shape that has one, so the
    # dependency stays out until a consumer needs to *read* the document
    # rather than print it.
    Crate(
        "replen-telemetry",
        "Tokens, cache, cost and interventions.",
        internal=("replen-core", "replen-events"),
    ),
    # --- surface
    # H8.1 is the item that makes this crate a suite rather than a doc comment:
    # an eval drives the real turn loop (`replen-agent`) over a recorded provider
    # (`replen-provider`) and a real ledger (`replen-budget`), so a regression points
    # at the component it names instead of at a second harness. `replen-testkit`
    # is a dev-dependency because the fixture workspace is a test's, not
    # something a release binary should link.
    Crate(
        "replen-evals",
        "Behavioural evals: what the agent did, not what it said.",
        deps=("serde_json",),
        internal=(
            "replen-core",
            "replen-errors",
            "replen-agent",
            "replen-provider",
            "replen-budget",
        ),
        dev=("replen-testkit",),
    ),
    # H8.9 grades *outcomes against cost*, which H8.1 does not: an eval asserts
    # what the agent did, and a benchmark task has a deterministic acceptance
    # check and four measured numbers. The crate reads the ledger rather than
    # keeping a second accounting: `replen-telemetry` folds the session log into the
    # settled spend and the token split, `replen-store` opens the log read-only, and
    # `replen-budget` is the one definition of what a credit is worth. `serde` is
    # the corpus and the reference record, `serde_json` the JSON-shaped task
    # files, `toml` the corpus itself, `thiserror` the typed refusals.
    #
    # `replen-testkit` is a **normal** dependency, not a dev one, and the reason is
    # the scratch root: the runner makes one ephemeral workspace per task, and
    # `scripts/gates/tmpdir.py` allows exactly one resolver of the approved
    # fixture root in the tree. A second `env::temp_dir` here would be the leak
    # that gate exists to stop. The crate is not shipped (`publish = false`) and
    # nothing links it, so the concern that keeps the helper a dev-dependency
    # elsewhere - a release binary shipping a fake clock - does not apply.
    Crate(
        "replen-bench",
        "Benchmark tasks, their acceptance checks and the four-number report.",
        deps=("serde", "serde_json", "thiserror", "toml"),
        internal=(
            "replen-core",
            "replen-budget",
            "replen-events",
            "replen-store",
            "replen-telemetry",
            "replen-testkit",
        ),
    ),
    # `replen-provider` is deliberately not declared here for `replen-testkit`: P1.1
    # had not written the provider trait when the fake was scaffolded, and a
    # fake written against a stub would be a fake of nothing. F0.7 defines the
    # trait it scripts against; when P1.1 lands, the fake moves behind the real
    # trait and this row gains the dependency back.
    # `replen-config` is a real dependency, not a test one: the socket fixture's
    # `PATH_LIMIT` re-exports the one definition in `replen_config::socket`, so a
    # fixture cannot accept a path the daemon's check refuses. The literal that
    # used to live here was the second copy H8.78 removed.
    # `toml` is a test dependency, not a dependency: the source checks parse
    # this crate's own manifest to refuse a target root outside the walk, and a
    # line scanner read an inline `bin = [{ path = ... }]` as nothing. The check
    # ships with the test target, so it must not link a TOML parser into the
    # library every later item compiles.
    Crate(
        "replen-testkit",
        "Fake provider, fake clock, temp workspace.",
        deps=("serde", "serde_json"),
        internal=("replen-core", "replen-config"),
        dev_workspace=("toml",),
    ),
    # H8.42: the production `Effects` host, moved out of the daemon so the
    # daemon and `replen run` run one type rather than two. The dependency
    # direction is `replen-daemon -> replen-workflow-host` and
    # `replen-cli -> replen-workflow-host`; the host never links either entry point,
    # and none of its own dependencies does, so there is no cycle. `nix` is
    # the safe `killpg` the deadline and the cancel use - the same pin the
    # daemon keeps for `setsid` - because `std` exposes no signal for a
    # process group.
    #
    # The crate also owns the one entry point that loads, gates and executes a
    # document, so `replen run --workflow <name> --item <id>` starts a graph with
    # the daemon's host instead of a second host beside it. The executor is
    # still the only writer of run state, and the item's `workflow:` line is
    # still written by this host, never by the command that starts it.
    Crate(
        "replen-workflow-host",
        "The production workflow host shared by the daemon and `replen run`.",
        deps=("nix",),
        internal=(
            "replen-core",
            "replen-config",
            "replen-agent",
            "replen-budget",
            "replen-kernel",
            "replen-plan",
            "replen-proto",
            "replen-provider",
            "replen-questions",
            "replen-roles",
            "replen-orchestrator",
        ),
        # The entry-point and state tests write a workflow document into a
        # scratch directory; `replen_testkit::TempDir` is the one root every
        # fixture uses, so the suite moves with `REPLEN_TEST_TMPDIR` and a failed
        # removal raises. Test-only, so it stays out of the release binary.
        dev=("replen-testkit",),
    ),
    # K3.15 answers the workspace graph query the TUI views draw, so the
    # daemon links the one query API (`replen-graph`) the canvas exporter uses;
    # a second selection in the daemon is the defect that item exists to
    # refuse. `replen-tui` is a dev-dependency because the witness has to draw
    # the frame the daemon sent, not a fixture: the test opens a socket,
    # reads the emitted `graph_view` fact, and renders it through the real
    # pane at 80x24 and 20x12. Only the test target links the client.
    #
    # `replen-permissions` is a real dependency, not a test one: `permissions.explain`
    # answers from the same `Broker` the tools ask, so the daemon needs the
    # broker in its binary. It was declared as a dev-dependency first, when only
    # a test constructed a policy; P1.28 moved it here, and the census is the
    # copy that `--force` regenerates.
    #
    # `replen-knowledge` is a real dependency too (K3.10c): `capability_bridge`
    # declares `ai.knowledge` from `replen_knowledge::tools::declare`, the one set
    # the generated stub is written from. A dev-dependency would leave a real
    # daemon cell with `tool.unknown`, which is the defect the item fixes.
    # There is no cycle: `replen-knowledge` depends on `replen-bridge` and never on
    # this crate.
    #
    # `replen-secrets` is a real dependency (A6.26): `budget.get` reports whether
    # a provider key is present, and the answer has to come from the tree's one
    # credential resolver, not from a second reader in this crate or the client.
    # `replen-tools` re-exports a store that discards the source, so the edge is
    # direct rather than through it.
    Crate(
        "replen-daemon",
        "The workspace daemon: one writer, one event log.",
        kind="bin",
        bin_name="replend",
        # `nix` is the safe `setsid`: a daemon started by the terminal client
        # must leave the terminal's session, and `pre_exec` would need an
        # `unsafe` block this workspace forbids. The child detaches itself
        # when the client's marker is in its environment.
        deps=("blake3", "nix"),
        # `replen-plan` and `replen-orchestrator` are the workflow read: the
        # daemon parses the one graph and projects the executor's `RunTrace`
        # for `workflow.graph`, and a second parser in this crate would be the
        # eighth layer the seventh exists to prevent. `replen-questions` is the
        # human gate's record and fold, so the daemon asks and answers on the
        # crate's facts rather than a second question format. `replen-context` is
        # the skills section's one renderer (S5.3c): the daemon hands the
        # catalog to `replen_agent::Context::with_skills` and the compiler's
        # `skills_lines` applies the budget and the elision count, so the
        # prompt cannot render a second, unbudgeted Level 1.
        internal=(
            "replen-core",
            "replen-config",
            "replen-proto",
            "replen-store",
            "replen-events",
            "replen-errors",
            "replen-agent",
            "replen-context",
            "replen-budget",
            "replen-provider",
            "replen-kernel",
            "replen-tools",
            "replen-repl-tools",
            "replen-repl-mcp",
            "replen-mcp",
            "replen-net",
            "replen-bridge",
            "replen-knowledge",
            "replen-roles",
            "replen-vault",
            "replen-vault-tools",
            "replen-graph",
            "replen-permissions",
            "replen-skills",
            "replen-sandbox",
            "replen-plan",
            "replen-orchestrator",
            "replen-questions",
            "replen-lsp",
            # A6.31: the daemon serves `app.*` from the one adapter registry
            # (`replen_app::Apps`) rather than from a second one in this crate, and
            # the adapter's messages are `replen_proto::app`'s types, which the
            # protocol already carries.
            "replen-app",
            # A6.26: the provider-presence answer reads the credential store, so
            # the daemon links the crate that resolves a key rather than growing
            # a second resolver for "is this provider's key present".
            "replen-secrets",
            # H8.42: the production workflow host moved to its own crate, and
            # `turn.rs` reaches it through `crate::workflow_host`, which is now
            # a re-export. The daemon keeps this edge rather than the host
            # living here, because `replen run` links the same type.
            "replen-web",
            "replen-workflow-host",
            # U9a: `diagnostics.doctor`, `diagnostics.records`, `config.check`
            # and `models.explain` are answered from the CLI's own library, so
            # the TUI, the daemon and `replen` run one implementation of each
            # rule. A second reader in this crate is the drift the item exists
            # to prevent. `replen-routing` reaches the daemon through `replen-cli`,
            # which is where the routing rule already lives.
            "replen-cli",
        ),
        # replen-events is a dev-dependency (U9b1): the install and remove tests
        # drive a package through replen_skills::Lifecycle, whose actor and
        # timestamp are the event log's types. The binary never links it; the
        # fixtures need the one clock and actor the lifecycle already takes.
        dev=("replen-testkit", "replen-events"),
    ),
    # The terminal client (P1.8). It speaks the protocol through `replen-proto`
    # and links `replen-client` for the workspace-aware layer that will grow on
    # top of it; `ratatui` draws and `crossterm` owns the terminal, the same
    # pair the prototype proved. `toml` parses the themes and the keymap, which
    # are data rather than code (SPEC.md section 5, layer 2).
    Crate(
        "replen-tui",
        "Cell-grid Rust terminal client for Replen.",
        kind="bin",
        bin_name="replen-tui",
        deps=(
            "crossterm",
            "serde",
            "serde_json",
            "toml",
            "tree-sitter",
            "tree-sitter-python",
            "tree-sitter-bash",
            "tree-sitter-cpp",
            "tree-sitter-glsl",
            "tree-sitter-json",
            "tree-sitter-luau",
            "tree-sitter-rust",
            "tree-sitter-typescript",
        ),
        pinned=(
            ("unicode-width", '"0.2.0"'),
            ("png", '"0.17"'),
            (
                "image",
                '{ version = "0.25", default-features = false, features = ["png", "jpeg", "webp"] }',
            ),
        ),
        internal=("replen-ui",),
        dev=("replen-web",),
    ),
    Crate(
        "replen-cli",
        "The `replen` command.",
        kind="bin",
        bin_name="replen",
        deps=("serde_json", "toml"),
        # `replen-plan` is the typed workflow graph `replen workflow explain`
        # reads: the layer comes from `replen-config` and the node vocabulary
        # from the crate that owns it, never from a second graph in the CLI.
        #
        # `replen-bridge` is the capability host `replen run` assembles (`A6.37`):
        # the registry the daemon answers through, never a second one.
        # `replen-knowledge` owns the `ai.knowledge` schemas and handlers, so the
        # headless run declares them by that crate's own `declare` rather
        # than restating ten schemas here. `replen-permissions` is the policy
        # type the run declares and the broker it hands to every handler.
        #
        # `replen-telemetry` is `replen cost`'s fold (H8.3): the verb reads a log
        # and prints what the crate projected, so the numbers have one author
        # and the CLI cannot grow a second total. `replen-evals` is the analyst
        # (A6.16) for the same reason: `replen improve analyse` reads the four
        # sources and writes the ledger the crate classifies, not a second
        # classifier in the command.
        #
        # `replen-coverage` and `replen-canvas` are `replen vault report` (V4.9): the
        # report projects the lockfile into generated cards and a Bases file,
        # and the canvas exporter draws the same rows. Both are the crate's
        # own writer, never a second one in the CLI.
        #
        # `replen-graph`, `replen-index`, `replen-workspace` and `replen-labels` are
        # `replen graph` (H8.124). `rebuild` is a local operation - it is needed
        # exactly when no daemon is running to answer - so the verb runs the
        # one indexer (`replen-index`) over the registry the workspace declares
        # (`replen-workspace`, because `Indexer::new` takes its `Registry` by
        # reference) and labels each node with the workspace's vocabulary
        # (`replen-labels`, whose `Registry` is the `LabelProjector` the pass
        # takes; a workspace with no file gets an empty registry, never a
        # projector that ignores labels). The three reads are `replen-graph`'s
        # map answers, the same functions the daemon serves `graph.overview`,
        # `graph.view` and `graph.node` with, so the CLI cannot grow a second
        # query model beside the one the TUI draws.
        internal=(
            "replen-core",
            "replen-config",
            "replen-client",
            "replen-errors",
            "replen-routing",
            "replen-store",
            "replen-secrets",
            "replen-tools",
            "replen-agent-skills",
            "replen-repl-tools",
            "replen-repl-mcp",
            "replen-plugins",
            "replen-mcp",
            "replen-net",
            "replen-ui",
            "replen-vault",
            "replen-vault-tools",
            "replen-agent",
            "replen-budget",
            "replen-events",
            "replen-kernel",
            "replen-bridge",
            "replen-knowledge",
            "replen-lsp",
            "replen-permissions",
            "replen-provider",
            "replen-sandbox",
            "replen-skills",
            "replen-addons",
            "replen-plan",
            "replen-telemetry",
            "replen-evals",
            "replen-coverage",
            "replen-canvas",
            "replen-graph",
            "replen-index",
            "replen-workspace",
            "replen-labels",
            # H8.42: `replen run --workflow` starts the graph with the daemon's
            # one host rather than a second host in this command. The type,
            # the loader and the executor entry point are the crate's.
            "replen-workflow-host",
        ),
        dev=(
            "replen-testkit",
            "replen-events",
            "replen-store",
            "replen-session",
        ),
    ),
    Crate(
        "replen-agent-skills",
        "Standard Agent Skills (SKILL.md) parsing, discovery and activation.",
        pinned=(("serde_yaml", '"0.9.34"'),),
        internal=("replen-core",),
        dev=("replen-testkit",),
    ),
    Crate(
        "replen-gui",
        "Pure-Rust egui GUI for Replen.",
        kind="bin",
        bin_name="replen-gui",
        deps=("serde", "serde_json"),
        pinned=(
            (
                "eframe",
                '{ version = "0.38.1", default-features = false, features = ["accesskit", "default_fonts", "glow", "wayland", "x11"] }',
            ),
            ("egui", '"0.38.1"'),
        ),
        pinned_dev=(
            ("egui_kittest", '{ version = "0.38.1", default-features = false }'),
        ),
        internal=("replen-ui",),
        dev=("replen-web",),
    ),
    Crate(
        "replen-plugins",
        "Out-of-process Go plugin host for Replen.",
        deps=("blake3", "serde", "serde_json", "thiserror", "toml"),
        internal=("replen-core",),
        dev=("replen-testkit",),
    ),
    Crate(
        "replen-pybindings",
        "Internal Rust extension bindings exposed behind Python REPL modules.",
        pinned=(
            (
                "pyo3",
                '{ version = "0.30.1", features = ["extension-module", "abi3-py310"] }',
            ),
        ),
    ),
    Crate(
        "replen-repl-mcp",
        "REPL-MCP configuration: session-scoped MCP servers without skill coupling.",
        deps=("serde", "toml"),
        internal=("replen-core",),
        dev=("replen-testkit",),
    ),
    Crate(
        "replen-repl-tools",
        "REPL-Tools manifests: session-local typed Python tool packages.",
        deps=("serde", "serde_json", "toml"),
        internal=("replen-core",),
        dev=("replen-testkit",),
    ),
    Crate(
        "replen-tui-mcp",
        "Headless MCP server and path explorer for the Replen TUI.",
        kind="bin",
        bin_name="replen-tui-mcp",
        deps=("serde", "serde_json", "nix"),
        pinned=(
            ("regex", '"1"'),
            ("portable-pty", '"0.9.0"'),
            ("vt100", '"0.18.1"'),
            ("unicode-width", '"0.2.0"'),
            ("png", '"0.17"'),
            ("font8x8", '{ version = "0.3.1", features = ["unicode"] }'),
        ),
        internal=("replen-mcp",),
    ),
    Crate(
        "replen-ui",
        "Shared Rust UI model: scene tree, themes, layout and semantic actions.",
        deps=("serde", "serde_json", "thiserror"),
        pinned=(
            ("unicode-segmentation", '"1.13.3"'),
            (
                "pulldown-cmark",
                '{ version = "0.13", default-features = false }',
            ),
        ),
    ),
    Crate(
        "replen-ui-web",
        "Rust/WASM web frontend for Replen.",
        deps=("serde", "serde_json"),
        pinned=(
            ("wasm-bindgen", '"0.2.130"'),
            ("wasm-bindgen-futures", '"0.4.80"'),
            ("js-sys", '"0.3.83"'),
            (
                "web-sys",
                '{ version = "0.3.83", features = ["Window", "Document", "Element", "HtmlElement", "Node", "NodeList", "Event", "EventTarget", "MouseEvent", "KeyboardEvent", "InputEvent", "HtmlInputElement", "HtmlTextAreaElement", "HtmlSelectElement", "Location", "Storage", "DomTokenList", "CssStyleDeclaration", "Response", "Request", "RequestInit", "Headers", "EventSource", "MessageEvent"] }',
            ),
        ),
        internal=("replen-ui",),
    ),
    Crate(
        "replen-web",
        "Loopback Rust web backend for Replen.",
        kind="bin",
        bin_name="replen-web",
        deps=("serde", "serde_json"),
        pinned=(
            ("axum", '{ version = "0.8.9", features = ["json", "http1", "tokio"] }'),
            ("futures-util", '"0.3.31"'),
            (
                "tokio",
                '{ version = "1.54.0", features = ["rt-multi-thread", "macros", "net", "sync", "time", "signal"] }',
            ),
        ),
        internal=(
            "replen-ui",
            "replen-plugins",
            "replen-core",
            "replen-proto",
            "replen-provider",
            "replen-secrets",
        ),
        dev=("replen-testkit",),
    ),
)


def internal_path(root: str, dep: str) -> str:
    """Return the path from a crate in `root` to the crate `dep`.

    A crate in `crates/` reaches its sibling with one `..`, which lands it back
    in `crates/`: `crates/replen-y/../replen-x` is `crates/replen-x`. A crate in another
    member root - `benches/replen-perf` - has to walk out of its root first and
    then name the sibling's root, because `benches/crates` is not a directory:
    `benches/replen-perf/../../crates/replen-x` is `crates/replen-x`.
    """
    depth = len(Path(root).parts)
    if root == "crates":
        return f"{'../' * depth}{dep}"
    return f"{'../' * (depth + 1)}crates/{dep}"


def manifest(crate: Crate) -> str:
    """Render one crate's `Cargo.toml` from its census entry."""
    # The edition, the Rust version and the publish flag live once, in
    # `[workspace.package]`; a crate inherits them so a bump is one edit.
    lines = [
        "[package]",
        f'name = "{crate.name}"',
        "version.workspace = true",
        "edition.workspace = true",
        "rust-version.workspace = true",
        "publish.workspace = true",
        "description = " + json.dumps(crate.summary),
        "",
    ]
    if crate.kind == "bin":
        lines += [
            "[[bin]]",
            f'name = "{crate.bin_name}"',
            'path = "src/main.rs"',
            "",
        ]
    for target in crate.benches:
        lines += [
            "[[bench]]",
            f'name = "{target}"',
            "harness = false",
            "",
        ]
    deps = [f"{dep}.workspace = true" for dep in crate.deps]
    deps += [f"{dep} = {spec}" for dep, spec in crate.pinned]
    deps += [
        f'{dep} = {{ path = "{internal_path(crate.root, dep)}" }}'
        for dep in crate.internal
    ]
    if deps:
        lines.append("[dependencies]")
        lines += deps
        lines.append("")
    dev = [f"{dep}.workspace = true" for dep in crate.dev_workspace]
    dev += [f"{dep} = {spec}" for dep, spec in crate.pinned_dev]
    dev += [
        f'{dep} = {{ path = "{internal_path(crate.root, dep)}" }}' for dep in crate.dev
    ]
    if dev:
        lines.append("[dev-dependencies]")
        lines += dev
        lines.append("")
    if crate.name != UNSAFE_EXEMPT:
        lines += ["[lints]", "workspace = true", ""]
    else:
        # The one crate that applies a landlock ruleset: syscalls, so `deny`
        # rather than the workspace `forbid`. It does not inherit the workspace
        # lints, which is what makes the exemption possible, so it restates the
        # clippy set too. Both tables come from this function so `--force`
        # reproduces the manifest instead of erasing half of it.
        lines += [
            "[lints.rust]",
            'unsafe_code = "deny"',
            "",
            "[lints.clippy]",
        ]
        lines += [
            f'{name} = {{ level = "{level}", priority = {priority} }}'
            for name, level, priority in UNSAFE_EXEMPT_CLIPPY
        ]
        lines.append("")
    return "\n".join(lines)


def source(crate: Crate) -> str:
    """Render one crate's first source file from its census entry."""
    body = f"//! {crate.summary}\n"
    if crate.kind == "bin":
        return (
            body
            + "\nfn main() {\n"
            + '    println!("{}: not implemented yet", env!("CARGO_PKG_NAME"));\n'
            + "}\n"
        )
    return body


# The dependency-shaped tables the check reads. `manifest()` writes the first
# two; `[build-dependencies]` is read because a person can add it by hand and
# every entry in it is one the generator cannot write back. The three stay
# apart in every message: a dev-dependency reported as a plain dependency is a
# refusal the reader has to decode.
DEPENDENCY_SECTIONS = ("dependencies", "dev-dependencies", "build-dependencies")

SECTION_LABELS = {
    "dependencies": "dependency",
    "dev-dependencies": "dev-dependency",
    "build-dependencies": "build-dependency",
}


@dataclass(frozen=True)
class ExpectedDependency:
    """One entry the census says a manifest must carry.

    `spec` is the table body `manifest()` writes, and it is compared as a
    parsed value rather than as a substring. `serde.workspace = true` and
    `serde = { workspace = true }` are the same declaration and both pass;
    `serde = "1"` is not, because `--force` would rewrite it. Comparing the
    value is what keeps the check and the generator from disagreeing about how
    a dependency is spelled.
    """

    spec: dict[str, object]
    label: str


def expected_dependencies(crate: Crate) -> dict[str, dict[str, ExpectedDependency]]:
    """Read the dependency tables `manifest(crate)` writes, by section.

    The spec values are read from the generator's own output instead of being
    restated here. A second copy of `{ workspace = true }` beside the one in
    `manifest()` is a second rule, and two rules drift; reading the generated
    manifest is what "compared by the same rule the generator writes" means.

    `[build-dependencies]` has no generated table yet, so its expected map is
    empty: every entry in it is reported by `check_dependencies`, and the
    render check reports the table itself.
    """
    generated = tomllib.loads(manifest(crate))
    labels: dict[tuple[str, str], str] = {}
    for dep in crate.deps:
        labels[("dependencies", dep)] = "declared dependency"
    for dep, _spec in crate.pinned:
        labels[("dependencies", dep)] = "pinned dependency"
    for dep in crate.internal:
        labels[("dependencies", dep)] = "internal dependency"
    for dep in crate.dev_workspace:
        labels[("dev-dependencies", dep)] = "declared dev-dependency"
    for dep, _spec in crate.pinned_dev:
        labels[("dev-dependencies", dep)] = "pinned dev-dependency"
    for dep in crate.dev:
        labels[("dev-dependencies", dep)] = "internal dev-dependency"
    expected: dict[str, dict[str, ExpectedDependency]] = {}
    for section in DEPENDENCY_SECTIONS:
        expected[section] = {
            dep: ExpectedDependency(spec, labels[(section, dep)])
            for dep, spec in generated.get(section, {}).items()
        }
    return expected


def inline_table(spec: object) -> str:
    """Render a dependency table body as TOML-ish prose for a diagnostic."""
    if not isinstance(spec, dict):
        return json.dumps(spec)
    parts: list[str] = []
    for key in sorted(spec):
        value = spec[key]
        if isinstance(value, bool):
            rendered = "true" if value else "false"
        else:
            rendered = json.dumps(value)
        parts.append(f"{key} = {rendered}")
    return "{ " + ", ".join(parts) + " }"


def is_dependency_section(key: str) -> bool:
    """Whether a TOML table name is a dependency table.

    `"dependencies"` has no hyphen before the suffix, so `endswith` alone
    misses the one table every crate has; that is the bug this predicate exists
    to not repeat.
    """
    return key == "dependencies" or key.endswith("-dependencies")


def is_workspace_inherited(spec: object) -> bool:
    """Whether a table body is a workspace inheritance (`foo.workspace = true`).

    Cargo also allows extra keys beside `workspace`, so the test is on the key,
    not on equality with the whole table. A feature added this way is still a
    dependency difference to the render check, because `manifest()` writes the
    plain inheritance.
    """
    return isinstance(spec, dict) and spec.get("workspace") is True


def workspace_dependency_names(root: Path) -> tuple[set[str], list[str]]:
    """Read the names the root manifest declares under `[workspace.dependencies]`.

    A crate's `foo.workspace = true` is an entry the crate's census row does
    not necessarily own: the root manifest owns the version and the features.
    Reading the names from the root rather than hardcoding an exemption list is
    what lets a new workspace dependency land without editing this file. A row
    whose name is absent from the root is left to the undeclared branch, because
    cargo cannot resolve it either.
    """
    path = root / "Cargo.toml"
    try:
        data = tomllib.loads(path.read_text(encoding="utf-8"))
    except (OSError, tomllib.TOMLDecodeError) as error:
        return set(), [
            f"{path.name}: cannot read the workspace dependency table: {error}"
        ]
    workspace = data.get("workspace", {})
    if not isinstance(workspace, dict):
        return set(), []
    table = workspace.get("dependencies", {})
    if not isinstance(table, dict):
        return set(), ["Cargo.toml: [workspace.dependencies] is not a table"]
    return set(table), []


# The workspace lint every inheriting crate relies on: `forbid`, not `deny`,
# because `forbid` cannot be overridden by an `allow` attribute inside a crate.
# Its presence is the root manifest's claim; a crate's `[lints] workspace = true`
# only proves the crate asked to inherit whatever the root declares.
WORKSPACE_UNSAFE_LINT = "forbid"


def workspace_lint_drift(root: Path) -> list[str]:
    """Read the root manifest's `[workspace.lints.rust]` and require the forbid.

    Each crate's inheritance is checked in `check_layout`, and that check sees
    only `[lints] workspace = true`. Removing the root line leaves the
    inheritance intact and the forbid gone, so the gate stayed green while the
    workspace no longer forbade `unsafe`. The unsafe census is the other half
    and cannot see it either: it looks for the one `deny` exemption, not for
    the level that exemption restates.

    Returns the drift, empty when the root declares the forbid. An unreadable
    root manifest is reported as one finding; `--check` has already refused a
    missing `Cargo.toml` with its cannot-run code before this runs.
    """
    path = root / "Cargo.toml"
    try:
        data = tomllib.loads(path.read_text(encoding="utf-8"))
    except (OSError, tomllib.TOMLDecodeError) as error:
        return [f"{path.name}: cannot read the workspace lint table: {error}"]
    workspace = data.get("workspace", {})
    if not isinstance(workspace, dict):
        return ["Cargo.toml: [workspace] is not a table"]
    lints = workspace.get("lints", {})
    if not isinstance(lints, dict):
        return ["Cargo.toml: [workspace.lints] is not a table"]
    rust = lints.get("rust", {})
    if not isinstance(rust, dict):
        return ["Cargo.toml: [workspace.lints.rust] is not a table"]
    if rust.get("unsafe_code") != WORKSPACE_UNSAFE_LINT:
        return [
            (
                "Cargo.toml: [workspace.lints.rust] must declare "
                f'unsafe_code = "{WORKSPACE_UNSAFE_LINT}"; the per-crate check '
                "sees only [lints] workspace = true, so the forbid must be "
                "asserted here"
            )
        ]
    return []


def unrepresentable_dependencies(data: dict[str, object]) -> list[tuple[str, str]]:
    """Dependency entries `manifest()` cannot write, as (table, dependency).

    The three top-level tables are read by `check_dependencies`. Every other
    dependency-shaped table - a target-scoped table or an unfamiliar `*-dependencies`
    table - is erased by `--force`; that is the same defect as a top-level entry
    with no census row, one table further out.
    """
    found: list[tuple[str, str]] = []
    for key, value in data.items():
        if key in DEPENDENCY_SECTIONS or not is_dependency_section(key):
            continue
        if isinstance(value, dict):
            found += [(f"[{key}]", dep) for dep in value]
    targets = data.get("target", {})
    if isinstance(targets, dict):
        for target_key, target in targets.items():
            if not isinstance(target, dict):
                continue
            for key, value in target.items():
                if is_dependency_section(key) and isinstance(value, dict):
                    found += [(f"[target.{target_key!r}.{key}]", dep) for dep in value]
    return found


def check_dependencies(
    crate: Crate, rel: Path, data: dict[str, object], workspace_dependencies: set[str]
) -> list[str]:
    """Compare one manifest's three dependency tables with the census, both ways.

    The old check proved only that each *declared* dependency was present, so a
    dependency written by hand and absent from the census passed - and the next
    `--force` erased it. That is how P1.8h, A6.20c and A6.20d each lost a
    manifest entry after a green gate, and why the comparison now runs in both
    directions. Every drift names the crate (through `rel`), the section and the
    dependency: "drift" without the three is a message the reader cannot act on.

    `foo.workspace = true` is allowed when the root manifest declares `foo`,
    because the workspace owns that entry. The render check is what reports that
    `manifest()` would not write it back, which is the erasure risk this item
    exists to expose; the semantic check only refuses an inheritance the root
    does not declare.
    """
    drift: list[str] = []
    expected = expected_dependencies(crate)
    for section in DEPENDENCY_SECTIONS:
        table = data.get(section, {})
        if not isinstance(table, dict):
            drift.append(f"{rel}: [{section}] is not a table")
            continue
        declared = expected[section]
        for dep, want in declared.items():
            if dep not in table:
                drift.append(f"{rel}: [{section}] missing {want.label} {dep}")
            elif table[dep] != want.spec:
                drift.append(
                    f"{rel}: [{section}] {want.label} {dep} is "
                    f"{inline_table(table[dep])}, the census writes "
                    f"{inline_table(want.spec)}"
                )
        kind = SECTION_LABELS[section]
        for dep in sorted(table):
            if dep in declared:
                continue
            if is_workspace_inherited(table[dep]):
                if dep in workspace_dependencies:
                    continue
                drift.append(
                    f"{rel}: [{section}] undeclared {kind} {dep} "
                    "(no workspace declaration in Cargo.toml)"
                )
                continue
            drift.append(f"{rel}: [{section}] undeclared {kind} {dep} (no census row)")
    for location, dep in unrepresentable_dependencies(data):
        drift.append(
            f"{rel}: dependency {dep} is declared under {location}, "
            "which the census does not generate"
        )
    return drift


def dependency_differences(
    actual: dict[str, object], expected: dict[str, object]
) -> list[str]:
    """Every dependency-table difference between a manifest and `manifest()`.

    The render check parses both sides, so ordering is not a difference here;
    the byte comparison reports it separately. The three sections are named
    apart for the same reason the semantic check names them.
    """
    found: list[str] = []
    for section in DEPENDENCY_SECTIONS:
        actual_table = actual.get(section, {})
        expected_table = expected.get(section, {})
        if not isinstance(actual_table, dict):
            found.append(f"[{section}] is not a table")
            continue
        if not isinstance(expected_table, dict):
            continue
        for dep in sorted(set(actual_table) | set(expected_table)):
            if dep not in expected_table:
                found.append(
                    f"[{section}] {dep} is {inline_table(actual_table[dep])} "
                    "and manifest() writes no entry"
                )
            elif dep not in actual_table:
                found.append(
                    f"[{section}] {dep} is missing; manifest() writes "
                    f"{inline_table(expected_table[dep])}"
                )
            elif actual_table[dep] != expected_table[dep]:
                found.append(
                    f"[{section}] {dep} is {inline_table(actual_table[dep])}; "
                    f"manifest() writes {inline_table(expected_table[dep])}"
                )
    return found


def strip_toml_comment(line: str) -> str:
    """Strip a TOML line's comment, respecting quoted `#` characters.

    Manifest descriptions are strings, so a naive split on `#` would eat text
    inside a quote. The scanner is small because the manifests are: a
    multiline string never appears in one.
    """
    in_basic = False
    in_literal = False
    escaped = False
    for index, character in enumerate(line):
        if in_basic:
            if escaped:
                escaped = False
            elif character == "\\":
                escaped = True
            elif character == '"':
                in_basic = False
        elif in_literal:
            if character == "'":
                in_literal = False
        elif character == '"':
            in_basic = True
        elif character == "'":
            in_literal = True
        elif character == "#":
            return line[:index]
    return line


def without_comments(text: str) -> str:
    """Return the manifest's lines with comments removed and nothing else changed.

    Line endings are kept, so a missing trailing newline or a CRLF file is a
    formatting difference rather than being excused as a comment. Non-comment
    trailing whitespace is kept too: a line with a trailing space has no
    comment, so `--force` would rewrite a byte and the difference is not
    documentation. Only a line whose comment bytes are the whole difference is
    in the comment class (a warning, because `--force` drops the documentation
    and changes no edge).
    """
    lines: list[str] = []
    for line in text.splitlines(keepends=True):
        body, ending = split_line_ending(line)
        code = strip_toml_comment(body)
        if code == body:
            # No comment: keep the line byte for byte, including a blank line
            # and any trailing whitespace on a code line.
            lines.append(line)
        elif code.strip():
            # A trailing comment: the whitespace before it is comment
            # separation, so trim that and keep the code plus its ending.
            lines.append(code.rstrip() + ending)
        # A comment-only line is dropped; it has no bytes `--force` keeps.
    return "".join(lines)


def split_line_ending(line: str) -> tuple[str, str]:
    """Split one line into its body and its exact line ending.

    `str.splitlines(keepends=True)` knows CRLF, LF and a bare CR; this keeps the
    ending rather than reconstructing it, so a CRLF manifest stays CRLF.
    """
    if line.endswith("\r\n"):
        return line[:-2], "\r\n"
    if line.endswith("\n"):
        return line[:-1], "\n"
    if line.endswith("\r"):
        return line[:-1], "\r"
    return line, ""


def render_diff(actual: str, expected: str) -> str:
    """Render a unified diff from the generated manifest to the checked-in one."""
    return "".join(
        difflib.unified_diff(
            expected.splitlines(keepends=True),
            actual.splitlines(keepends=True),
            fromfile="manifest()",
            tofile="Cargo.toml",
        )
    )


def check_render(
    crate: Crate,
    rel: Path,
    raw: bytes,
    text: str,
    actual_data: dict[str, object],
) -> tuple[list[str], list[str]]:
    """Compare a checked-in manifest with `manifest(crate)`, byte for byte.

    `--force` writes `manifest(crate)` through `Path.write_text`, so the
    comparison is against `manifest(crate).encode("utf-8")` and the caller
    passes the file's bytes, not a text read that translated CRLF to LF. A
    manifest that renders identically is one `--force` reproduces; every other
    manifest is one `--force` rewrites. The classes are kept apart because they
    mean different things:

    - a dependency-table difference is a failure: the census would erase the
      entry, which is the loss this check exists to prevent;
    - a comment-only difference is a warning: the generator cannot emit a
      comment, so `--force` would drop documentation but change no edge;
    - any other difference (line endings, trailing whitespace, ordering, a
      non-dependency table) is a failure: `--force` would rewrite bytes the
      generator owns and a hand-written table would vanish.

    The diff is part of the report, because a crate name alone does not tell a
    reader which line `--force` would change.
    """
    expected = manifest(crate)
    expected_bytes = expected.encode("utf-8")
    if raw == expected_bytes:
        return [], []
    diff = render_diff(text, expected)
    expected_data = tomllib.loads(expected)
    differences = dependency_differences(actual_data, expected_data)
    if differences:
        return [
            f"{rel}: manifest() would rewrite the dependency tables:\n  "
            + "\n  ".join(differences)
            + "\n"
            + diff
        ], []
    if actual_data == expected_data:
        if without_comments(text) == without_comments(expected):
            return [], [
                f"{rel}: comment-only difference; `--force` would drop the "
                "comments:\n" + diff
            ]
        return [
            f"{rel}: manifest() writes the same tables, but the bytes differ "
            "(line endings, whitespace, ordering or formatting); `--force` "
            "would rewrite it:\n" + diff
        ], []
    return [
        f"{rel}: manifest differs outside the dependency tables; "
        "`--force` would rewrite it:\n" + diff
    ], []


# The path-glob implementations this tree allows, and the question each answers.
#
# A path matcher is a grammar with one answer per (pattern, path). Two answers
# for one grammar is how a scope check and a coverage selector drift apart:
# A6.11d found the graph's copy, A6.11e moved it into `replen-plan`, and A6.11f
# found a third one in the coverage resolver. This table names the modules that
# may carry the grammar, so a fourth one is a red `--check` instead of a review
# finding six items later.
#
# The table has two kinds of row, because there are two fingerprints.
# `carries_path_glob` finds the full grammar - a `/` split, a `"**"` segment
# and a character class - and `carries_classless_glob` finds the narrower
# languages: the same question, no class, written by splitting on `/`, by
# walking the pattern and the text as `&[char]`, or by splitting a filename
# pattern once on `*`. All are real questions this tree asks, and all are named
# here so a new one is refused with its file rather than passing silently:
#
# - `replen_plan::matches` is the one full grammar (classes, `*`, `?`, `**`), and
#   the answer every scope, coverage and scheduler call must agree on.
# - `replen-vault`'s symbol lookup asks a different question - does a claim's
#   note-path pattern cover this symbol's path - and deliberately has no
#   classes, because a claim's language is `*`, `?` and `**` only.
# - `replen-roles`' implementer and reviewer ask the board's question: does this
#   item's scope cover this changed path? Its `*` crosses `/`, a bare name
#   matches at any depth, and there are no classes; the reviewer mirrors
#   `scripts/coord/dispatch.py` so a review cannot pass what the merge refuses.
# - `replen-permissions`' rule language asks the question a `permissions.toml`
#   rule is written in: does this permission rule govern this resource path?
#   It is the char-wise shape - no `/` split, `'*'`, `'?'` and `'/'` compared
#   one character at a time - and it is why the classless fingerprint cannot
#   key on `.split('/')` alone.
# - `replen-lsp`'s root-marker language asks a smaller question: is a file whose
#   name has this prefix and this suffix present in this directory? One `*`,
#   one directory, no `**` and no classes.
# - `replen-scheduler`'s module is not a path matcher: `overlap` asks whether two
#   patterns can name one path, a relation `replen_plan::matches` cannot answer.
#   Its class parser is the cost of that second question, and it is named here
#   rather than left for the scanner to guess.
#
# The board is the last row and it is a Python path, which the scan's
# `crates/*/src/**/*.rs` glob can never reach. The row is there for the
# refusal message: every red lists the allowlist, and the board is the
# authority a scope is written in, so a reader told "call `replen_plan::matches`"
# should see the language the board actually implements beside it. The board's
# `glob_matches` (does this item's scope cover this changed path?),
# `glob_overlaps` (can two scope patterns name one path?) and
# `_is_generated_artefact` (is this path a generated artefact?) are one
# language in one module and are named by that row.
#
# Two path matchers in the tree are deliberately not rows:
#
# - `replen_merge::conflict::Pattern` is exact, basename, suffix or prefix. That
#   is a literal-form path matcher: it asks "is this path under that prefix",
#   never "does this pattern name this path", and `starts_with` has one answer
#   to drift from. The subject here is wildcard pattern languages.
# - `replen_tools::search::glob_matcher` delegates to `ignore::Override`, so the
#   gitignore grammar is that crate's and not this tree's. There is no local
#   matcher to allow, and a row would name a language nobody here wrote.
GLOB_IMPLEMENTATIONS: dict[str, str] = {
    "crates/replen-plan/src/glob.rs": (
        "does a scope name this path? the one full grammar: classes, `*`, `?`, `**`"
    ),
    "crates/replen-scheduler/src/glob.rs": (
        "can two scope patterns name one path? the overlap relation, not a path matcher"
    ),
    "crates/replen-vault/src/symbols.rs": (
        "does a claim's note-path pattern cover this symbol's path? "
        "`*` and `?` inside a component, `**` across components, no classes"
    ),
    "crates/replen-roles/src/implementer.rs": (
        "does this item's scope cover this changed path? the board's language: "
        "`*` crosses `/`, `?` is one character, a bare name matches at any depth"
    ),
    "crates/replen-roles/src/reviewer.rs": (
        "does this frozen commit stay inside its scope? the reviewer's mirror of "
        "the board's language, refusing a class it cannot check"
    ),
    "crates/replen-permissions/src/pattern.rs": (
        "does this permission rule govern this resource path? the char-wise "
        "classless language: `*` stops at `/`, `?` is one character, `**` "
        "crosses separators, `**/` matches zero directories"
    ),
    "crates/replen-lsp/src/registry.rs": (
        "is a file whose name has this prefix and this suffix present in this "
        "directory? one `*`, one directory, no `**` and no classes"
    ),
    "scripts/coord/dispatch.py": (
        "does this item's scope cover this changed path? the board's language, "
        "the authority the roles mirror: `*` crosses `/`, `?` is one character, "
        "a bare name at any depth, `dir/**` as a prefix"
    ),
}


def carries_path_glob(text: str) -> bool:
    """Whether a source text carries the path-glob grammar's markers.

    The unit is the module, not the function: the plan's matcher is spread over
    `matches`, `segments_match`, `segment_matches` and `class_at`, and a copy
    spreads the same way. A file carries the grammar when its code (line
    comments excluded) splits a path on `/`, tests a whole segment against the
    `"**"` spelling, and reads a class range (`-` inside brackets closed by
    `]`). Each marker alone is ordinary string handling; the three together are
    the grammar, and a file that has them is answering "does this pattern name
    this path" whether or not it says so. A narrower, classless language (the
    vault's symbol lookup, the board's `fnmatch`) is a different question and
    does not carry the third marker; [`carries_classless_glob`] catches it
    instead, and the copy this check refuses is the one three call sites
    actually held.
    """
    code = "\n".join(
        line for line in text.splitlines() if not line.lstrip().startswith("//")
    )
    segments = "split('/')" in code or 'split("/")' in code
    whole_segment = '"**"' in code
    class_range = "'-'" in code and "']'" in code
    return segments and whole_segment and class_range


def carries_classless_glob(text: str) -> bool:
    """Whether a source text carries a classless path-matcher language.

    The narrower languages answer a different question than `replen_plan::matches`
    - a claim's note path, the board's scope cover, a permission rule's
    resource, a root marker's filename - and they spell it with a wildcard and
    no class. Three shapes are the same language, and all three have to be
    recognised:

    - **Split.** A path split on `/`, a `**` segment or prefix, and a
      single-character wildcard (`*` or `?`).
    - **Char-wise.** The pattern and the text walked as `&[char]` slices, with
      `'*'`, `'?'` and `'/'` compared one character at a time. This is
      `replen-permissions`' rule language, and a fingerprint keyed on
      `.split('/')` alone could not see it: the matcher never splits, so the
      module answered "does this rule govern this resource" with a second
      grammar while the census stayed green.
    - **Prefix/suffix.** A pattern split once on `'*'`, then compared by
      `starts_with` and `ends_with`. This is `replen-lsp`'s root-marker language
      (`*.project.json`), and it is the smallest one: one wildcard, one
      directory, one question.

    Requiring the `/` comparison in the char-wise shape is what keeps it from
    matching ordinary character handling: a path language has to know where
    its separator is, whether it splits on it or compares it. The wildcard is
    what separates all three shapes from ordinary path handling, and requiring
    it keeps the check from flagging a file that merely mentions `"**"` in a
    doc or a fixture.

    The leading `.` in `.split('/')` is deliberate: `rsplit('/')` is a
    basename split, not a path split, and a fingerprint that accepted it would
    refuse every module that takes a file's last component.
    """
    code = "\n".join(
        line for line in text.splitlines() if not line.lstrip().startswith("//")
    )
    segments = ".split('/')" in code or '.split("/")' in code
    double_star = '"**"' in code or '"/**"' in code
    wildcard = "'*'" in code or "b'*'" in code or "'?'" in code or "b'?'" in code
    split_shape = segments and double_star and wildcard
    char_wildcards = ("'*'" in code or "b'*'" in code) and (
        "'?'" in code or "b'?'" in code
    )
    char_separator = "'/'" in code or "b'/'" in code
    char_slices = "Vec<char>" in code or "[char]" in code
    char_shape = char_wildcards and char_separator and char_slices
    prefix_suffix_shape = "split_once('*')" in code and "ends_with(" in code
    return split_shape or char_shape or prefix_suffix_shape


def check_glob_census(root: Path) -> list[str]:
    """Refuse a path matcher outside the named implementations.

    The scan reads production crate sources only, `crates/*/src/**/*.rs`, and
    that root is deliberate rather than an omission. The measured fact is that
    the narrower roots are clean: neither fingerprint fires on any of the 217
    sources under `crates/*/tests`, the three under `crates/*/examples`, or
    `crates/*/benches`, which has no directory in this tree at all. Widening
    the root today would therefore buy nothing and would need a parser to stay
    true. What would trip it is a matcher copied into a test helper or a
    fixture to exercise the one in `replen_plan` - and that is the case the scan
    would then have to tell from a test that merely spells the grammar, which a
    substring test cannot. The matchers outside this root are named in
    `docs/architecture.md` instead, and the board's language has a row in
    [`GLOB_IMPLEMENTATIONS`] by path even though the glob cannot reach it,
    because that row is what the refusal message prints.

    The check names what is allowed rather than what is refused: a new file
    that answers a matcher's question has to be added to
    [`GLOB_IMPLEMENTATIONS`] with the question it really answers, which is a
    review a scanner cannot make. The failure names the question's one
    full-grammar answer, `replen_plan::matches`, so a reader who planted the copy
    is told where it belongs. A source the scan cannot read is reported, never
    skipped: a guard that quietly ignores a file is green for the file it did
    not see.
    """
    drifted: list[str] = []
    for path in sorted(root.glob("crates/*/src/**/*.rs")):
        relative = path.relative_to(root).as_posix()
        try:
            text = path.read_text(encoding="utf-8")
        except (OSError, UnicodeDecodeError) as error:
            drifted.append(f"{relative}: cannot be read by the glob census: {error}")
            continue
        if relative in GLOB_IMPLEMENTATIONS:
            continue
        allowed = ", ".join(sorted(GLOB_IMPLEMENTATIONS))
        if carries_path_glob(text):
            drifted.append(
                f"{relative}: defines a path-glob matcher; the workspace has "
                f"one, `replen_plan::matches` ({allowed}). Call it instead of a "
                "second grammar"
            )
        elif carries_classless_glob(text):
            drifted.append(
                f"{relative}: defines a classless path matcher; add it to "
                "GLOB_IMPLEMENTATIONS with the question it answers, or call "
                f"`replen_plan::matches` ({allowed})"
            )
    return drifted


def check_layout(
    root: Path, crates: tuple[Crate, ...] = CRATES
) -> tuple[list[str], list[str], list[str]]:
    """Verify the census, not the source.

    The census owns the crate set, the manifest's identity, its dependency
    tables, the lint inheritance and the workspace `forbid` every crate
    inherits. It does not own a crate's source: an item
    edits `crates/<name>/src/`, and a gate that demanded the skeleton text back
    would forbid the work it exists to unblock.

    The return is `(missing, drifted, warned)`. `missing` and `drifted` are
    failures; `warned` is the comment-only render differences, which name the
    crate and the documentation `--force` would drop without changing an edge.
    The three lists are accumulated across every crate, so one run reports
    every drift rather than the first.

    `crates` is a parameter so `--self-test` can run this exact function over a
    generated fixture, instead of over a second copy of the comparison.
    """
    missing: list[str] = []
    drifted: list[str] = []
    warned: list[str] = []

    workspace_dependencies, root_drift = workspace_dependency_names(root)
    drifted += root_drift
    # The root's own forbid, not only each crate's inheritance of it: the
    # per-crate check below is green when the line is deleted, because
    # `workspace = true` stays true. See `workspace_lint_drift`.
    drifted += workspace_lint_drift(root)

    for crate in crates:
        directory = root / crate.root / crate.name
        manifest_path = directory / "Cargo.toml"
        source_path = directory / (
            "src/main.rs" if crate.kind == "bin" else "src/lib.rs"
        )

        if not manifest_path.exists():
            missing.append(str(manifest_path.relative_to(root)))
            continue
        if not source_path.exists():
            missing.append(str(source_path.relative_to(root)))

        rel = manifest_path.relative_to(root)
        # Read bytes, not text: `Path.read_text` opens with universal newlines
        # and translates CRLF/CR to LF, which would hide exactly the rewrite
        # `--force` would make. `text` keeps the file's real line endings for
        # the TOML parser and the diff; `raw` is what the render check compares.
        raw = manifest_path.read_bytes()
        try:
            text = raw.decode("utf-8")
        except UnicodeDecodeError as error:
            drifted.append(f"{rel}: not valid UTF-8: {error}")
            continue
        if f'name = "{crate.name}"' not in text:
            drifted.append(f"{rel}: name does not match the census")
        if crate.kind == "bin" and "[[bin]]" not in text:
            drifted.append(f"{rel}: bin crate without [[bin]]")
        if crate.kind == "lib" and "[[bin]]" in text:
            drifted.append(f"{rel}: lib crate declares a [[bin]]")

        # A bare CR or a UTF-8 BOM decodes as UTF-8 and then fails the TOML
        # grammar, before any diff can be computed. Report that one finding and
        # skip the render and lint checks: a diff over a document whose grammar
        # is unknown, and a substring search for the lint table over the same
        # bytes, would each add a finding that is not about the real defect.
        try:
            data = tomllib.loads(text)
        except tomllib.TOMLDecodeError as error:
            drifted.append(f"{rel}: not valid TOML: {error}")
            continue

        # The dependency tables are the census's, in both directions. The old
        # check read one direction only - each declared entry had to be present
        # - so a hand-added entry passed and the next `--force` erased it. The
        # comparison parses the manifest, so the check and the generator cannot
        # disagree about how an entry is spelled. The render check goes one step
        # further and compares the bytes: a manifest that `manifest()` does not
        # reproduce is one `--force` rewrites, even when every edge parses.
        drifted += check_dependencies(crate, rel, data, workspace_dependencies)
        render_drift, render_warnings = check_render(crate, rel, raw, text, data)
        drifted += render_drift
        warned += render_warnings

        # Read the inheritance from the parsed `[lints]` table, not from the
        # manifest text. `[lints] # why` and `[lints] ` parse to the same table
        # as the generated spelling; a substring search calls either one a
        # missing inheritance and adds a false drift on top of the render
        # finding, which is the byte difference that really exists.
        lints = data.get("lints", {})
        if not isinstance(lints, dict):
            lints = {}
        inherits = lints.get("workspace") is True
        if crate.name == UNSAFE_EXEMPT:
            if inherits:
                drifted.append(
                    f"{manifest_path.relative_to(root)}: must not inherit the workspace "
                    "unsafe_code = forbid"
                )
            rust_lints = lints.get("rust", {})
            if (
                not isinstance(rust_lints, dict)
                or rust_lints.get("unsafe_code") != "deny"
            ):
                drifted.append(
                    f"{manifest_path.relative_to(root)}: must declare unsafe_code = deny"
                )
        elif not inherits:
            drifted.append(
                f"{manifest_path.relative_to(root)}: does not inherit the workspace lints"
            )

    # The source scan is not the skeleton check the docstring refuses: it does
    # not own a crate's text, it owns one structural claim about the tree -
    # that the path-glob grammar has one implementation. A new matcher is a
    # new grammar, and the census is where a new crate or a new dependency is
    # already declared.
    drifted += check_glob_census(root)

    # A crate directory outside the census is a layout defect: nothing generates
    # it, so nothing will maintain it. Every member root `Cargo.toml` names is
    # scanned, not just `crates/`: `benches/replen-perf` was hand-written under a
    # second member root and this loop could not see it, so a bench crate no
    # census row declared passed `--check` for as long as nobody looked.
    #
    # The roots scanned are the manifest's, and the census constant is compared
    # against them first: a hand-kept list was blind in the same direction one
    # level out. Adding `"tools/*"` to `Cargo.toml` and planting
    # `tools/zzz-unregistered/` stayed green while the list above was the only
    # thing read, so the list is now checked rather than trusted.
    declared_roots, member_drift = workspace_member_roots(root)
    drifted += member_drift
    census: dict[str, set[str]] = {}
    for crate in crates:
        census.setdefault(crate.root, set()).add(crate.name)
    scanned = {crate.root for crate in crates} | set(declared_roots)
    for member_root in sorted(scanned):
        member_dir = root / member_root
        if not member_dir.is_dir():
            continue
        for entry in sorted(member_dir.iterdir()):
            if entry.is_dir() and entry.name not in census.get(member_root, set()):
                drifted.append(f"{member_root}/{entry.name}: not in the census")

    return missing, drifted, warned


def workspace_member_roots(root: Path) -> tuple[tuple[str, ...], list[str]]:
    """Read the member roots the root manifest globs, and any drift from the census.

    `[workspace].members` is a list of globs - `"crates/*"`, `"benches/*"` - and
    each one names a directory whose children are workspace members. The layout
    check has to scan exactly those directories, so it reads them rather than
    keeping a second copy: a hand-kept `WORKSPACE_MEMBER_ROOTS` was correct for
    `crates/` and `benches/` and blind to a root added to the manifest, which is
    how a bench crate outside the census shipped in the first place.

    A glob that is not `<directory>/*` is drift: the check cannot tell which
    directory to scan, and guessing would hide whatever it guessed wrong about.

    Returns `(roots, drifted)`. `roots` is sorted and de-duplicated so the scan
    order and the comparison are both stable.
    """
    path = root / "Cargo.toml"
    try:
        data = tomllib.loads(path.read_text(encoding="utf-8"))
    except (OSError, tomllib.TOMLDecodeError) as error:
        return (), [f"{path.name}: cannot read the workspace member list: {error}"]
    workspace = data.get("workspace", {})
    if not isinstance(workspace, dict):
        return (), []
    members = workspace.get("members", [])
    if not isinstance(members, list):
        return (), ["Cargo.toml: [workspace].members is not a list"]

    drifted: list[str] = []
    roots: set[str] = set()
    for member in members:
        if not isinstance(member, str):
            drifted.append(f"Cargo.toml: workspace member {member!r} is not a string")
            continue
        directory, separator, glob = member.partition("/")
        if separator != "/" or glob != "*" or not directory:
            drifted.append(
                f"Cargo.toml: workspace member {member!r} is not a "
                "`<directory>/*` glob the layout check can scan"
            )
            continue
        roots.add(directory)

    found = tuple(sorted(roots))
    census = tuple(sorted(WORKSPACE_MEMBER_ROOTS))
    if found != census:
        drifted.append(
            "Cargo.toml: [workspace].members declares "
            f"{list(found)} and the census scans {list(census)}; add the root "
            "to WORKSPACE_MEMBER_ROOTS in scripts/scaffold.py in the same commit"
        )
    return found, drifted


# The crate the self-test plants its edits in: it has a workspace dependency,
# an internal dependency and a dev-dependency, so every case has a section to
# edit without the test inventing one.
SELF_TEST_CRATE = "replen-errors"

# A path-glob matcher, planted in the fixture tree to prove the census can see
# one. It is the shape the coverage resolver carried until A6.11f: a segment
# split, a `"**"` segment, a class range. The fixture is read, not compiled, so
# the only requirement is that the fingerprint fires on a real duplicate.
DUPLICATE_MATCHER = """\
fn glob_match(pattern: &str, path: &str) -> bool {
    let pattern: Vec<&str> = pattern.split('/').collect();
    let path: Vec<&str> = path.split('/').collect();
    segments_match(&pattern, &path)
}

fn segments_match(pattern: &[&str], path: &[&str]) -> bool {
    match pattern.split_first() {
        None => path.is_empty(),
        Some((head, rest)) if *head == "**" => {
            (0..=path.len()).any(|skip| segments_match(rest, &path[skip..]))
        }
        Some((head, rest)) => path
            .split_first()
            .is_some_and(|(first, tail)| segment_match(head, first) && segments_match(rest, tail)),
    }
}

fn segment_match(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();
    match pattern.first() {
        Some('[') => pattern
            .iter()
            .position(|character| *character == ']')
            .is_some_and(|close| class_match(&pattern[1..close], text[0])),
        Some(other) => text.first() == Some(other),
        None => text.is_empty(),
    }
}

fn class_match(class: &[char], character: char) -> bool {
    let mut index = 0;
    while index + 2 < class.len() {
        if class[index + 1] == '-' && class[index] <= character && character <= class[index + 2] {
            return true;
        }
        index += 3;
    }
    false
}
"""

# A classless path matcher, planted to prove the second fingerprint fires. It is
# the shape the vault's symbol lookup and the board's scope language share: a
# `/` split, a `**` segment, and `*`/`?` inside one component. No character
# class, which is exactly why the full-grammar fingerprint cannot see it.
CLASSLESS_MATCHER = """\
fn claim_matches(pattern: &str, path: &str) -> bool {
    let pattern: Vec<&str> = pattern.split('/').collect();
    let path: Vec<&str> = path.split('/').collect();
    components_match(&pattern, &path)
}

fn components_match(pattern: &[&str], path: &[&str]) -> bool {
    let Some((head, rest)) = pattern.split_first() else {
        return path.is_empty();
    };
    if *head == "**" {
        return (0..=path.len()).any(|skip| components_match(rest, &path[skip..]));
    }
    let Some((part, tail)) = path.split_first() else {
        return false;
    };
    let head: Vec<char> = head.chars().collect();
    let part: Vec<char> = part.chars().collect();
    (head.first() == Some(&'?') || head.first() == part.first())
        && components_match(rest, tail)
}
"""

# The same classless language written the other way, planted to prove the
# fingerprint sees a char-wise matcher as well as a splitting one. This is
# `replen-permissions`' shape: no `/` split anywhere, the pattern and the text
# walked as `&[char]`, and `'*'`, `'?'` and `'/'` compared one character at a
# time. A fingerprint keyed on `.split('/')` cannot see it, which is how the
# permissions glob passed this census while answering the same question.
CHARWISE_MATCHER = """\
fn governs(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();
    glob_at(&pattern, &text)
}

fn glob_at(pattern: &[char], text: &[char]) -> bool {
    let Some(&first) = pattern.first() else {
        return text.is_empty();
    };
    match first {
        '*' if pattern.get(1) == Some(&'*') => {
            let rest = &pattern[2..];
            if rest.is_empty() {
                return true;
            }
            (0..=text.len()).any(|offset| glob_at(rest, &text[offset..]))
        }
        '*' => {
            let rest = &pattern[1..];
            let mut offset = 0;
            loop {
                if glob_at(rest, &text[offset..]) {
                    return true;
                }
                if offset >= text.len() || text[offset] == '/' {
                    return false;
                }
                offset += 1;
            }
        }
        '?' => !text.is_empty() && text[0] != '/' && glob_at(&pattern[1..], &text[1..]),
        literal => !text.is_empty() && text[0] == literal && glob_at(&pattern[1..], &text[1..]),
    }
}
"""

# The smallest classless shape, planted to prove the prefix/suffix fingerprint
# fires: one `*`, compared by `starts_with` and `ends_with`, which is
# `replen-lsp`'s root-marker language. No `/` split and no `&[char]`, so the two
# larger shapes cannot see it.
PREFIX_SUFFIX_MATCHER = """\
fn marker_present(root: &Path, marker: &str) -> bool {
    let Some((prefix, suffix)) = marker.split_once('*') else {
        return root.join(marker).exists();
    };
    let Ok(entries) = std::fs::read_dir(root) else {
        return false;
    };
    entries.flatten().any(|entry| {
        entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with(prefix) && name.ends_with(suffix))
    })
}
"""


def write_fixture(root: Path, crates: tuple[Crate, ...] = CRATES) -> None:
    """Render a complete census tree, so the check has a tree to read.

    The root manifest carries a `[workspace.dependencies]` table declaring
    every workspace dependency the fixture crates inherit - derived from the
    census, not a hand-kept list - so the fixture is a valid workspace. The
    table also has entries no single crate declares, which is what lets the
    allow case prove a `foo.workspace = true` row is accepted when the root
    owns it. The `members` list is derived the same way: the layout check
    compares it against `WORKSPACE_MEMBER_ROOTS`, so writing it by hand here
    would compare the constant with a copy of itself.
    """
    root.mkdir(parents=True, exist_ok=True)
    workspace_dependencies = sorted(
        {dep for crate in crates for dep in (*crate.deps, *crate.dev_workspace)}
    )
    # The member list is derived from the census, not written down: the layout
    # check compares the manifest's roots against `WORKSPACE_MEMBER_ROOTS`, so a
    # fixture that hardcoded one would test the constant against itself.
    members = sorted({crate.root for crate in crates})
    rendered = ", ".join(f'"{member}/*"' for member in members)
    root_manifest = (
        "[workspace]\n"
        'resolver = "3"\n'
        f"members = [{rendered}]\n"
        "\n[workspace.lints.rust]\n"
        f'unsafe_code = "{WORKSPACE_UNSAFE_LINT}"\n'
        "\n[workspace.dependencies]\n"
    )
    root_manifest += "".join(f'{dep} = "1"\n' for dep in workspace_dependencies)
    (root / "Cargo.toml").write_text(root_manifest, encoding="utf-8")
    for crate in crates:
        directory = root / crate.root / crate.name
        (directory / "src").mkdir(parents=True, exist_ok=True)
        (directory / "Cargo.toml").write_text(manifest(crate), encoding="utf-8")
        source_path = directory / (
            "src/main.rs" if crate.kind == "bin" else "src/lib.rs"
        )
        source_path.write_text(source(crate), encoding="utf-8")


def self_test() -> int:
    """Prove the dependency and render checks red, on a generated fixture tree.

    A check nobody has watched refuse is a check nobody knows works, and this
    one shipped for months reading a single direction. The fixture is the real
    census rendered by `manifest()`, so the control also proves the check and
    the generator agree about every declared entry; each case then plants
    exactly one hand edit in one fixture manifest and requires the drift to
    name the crate, the section and the dependency. The edit is removed and the
    tree must go green again, which is the half that proves the fixture is not
    red for an unrelated reason.

    The cases also pin the three classes the render check separates: a
    dependency difference is a failure, a comment-only difference is a warning,
    and a reordering or a hand-written non-dependency table is a failure. The
    glob census gets the same control: a full-grammar matcher, a splitting
    classless one, a char-wise one and a prefix/suffix one are planted in the
    fixture and must each be refused, each allowlisted classless
    implementation must stay green, and a source that is not UTF-8 must be
    reported rather than skipped; each is then removed and the tree must be
    green.

    Exit codes follow the gate convention: 0 clean, 1 a violation (the check
    is wrong), 2 could not run (no fixture root, or a cleanup that failed).
    """
    base = Path(
        os.environ.get("REPLEN_TEST_TMPDIR", "/tmp/opencode")  # noqa: S108 (approved)
    )
    try:
        base.mkdir(parents=True, exist_ok=True)
        work = Path(tempfile.mkdtemp(prefix="replen-scaffold-", dir=base))
    except OSError as error:
        print(
            f"self-test: cannot create a fixture under {base}: {error}",
            file=sys.stderr,
        )
        return 2

    failures: list[str] = []
    try:
        write_fixture(work)
        target = work / "crates" / SELF_TEST_CRATE / "Cargo.toml"
        original = target.read_bytes().decode("utf-8")

        missing, drifted, warned = check_layout(work)
        if missing or drifted or warned:
            failures.append(
                "the generated tree is not clean:\n"
                + "\n".join(missing + drifted + warned)
            )

        # The glob census has its own control, because a scan that reads nothing
        # is green. Plant a real matcher outside `replen-plan`, require the red to
        # name the file and the one implementation, then remove it and require
        # the tree green again.
        duplicate = work / "crates" / SELF_TEST_CRATE / "src" / "duplicate.rs"
        duplicate.write_text(DUPLICATE_MATCHER, encoding="utf-8")
        planted_missing, planted_drifted, planted_warnings = check_layout(work)
        planted = "\n".join(planted_missing + planted_drifted + planted_warnings)
        duplicate_relative = f"crates/{SELF_TEST_CRATE}/src/duplicate.rs"
        if duplicate_relative not in planted:
            failures.append(
                f"a planted path matcher in {duplicate_relative} was not refused:\n"
                f"{planted or '(clean)'}"
            )
        if "replen_plan::matches" not in planted:
            failures.append(
                "a planted path matcher was refused without naming "
                f"`replen_plan::matches`:\n{planted or '(clean)'}"
            )
        duplicate.unlink()
        restored_missing, restored_drifted, restored_warnings = check_layout(work)
        if restored_missing or restored_drifted or restored_warnings:
            failures.append(
                "the fixture with the planted matcher removed is not clean:\n"
                + "\n".join(restored_missing + restored_drifted + restored_warnings)
            )

        # The classless half of the same control. The full-grammar fingerprint
        # cannot see a matcher with no character class, so a control that only
        # planted `DUPLICATE_MATCHER` would stay green if the classless branch
        # were deleted. Plant one, require the red to name its file and the
        # allowlist, then require the tree green again.
        classless = work / "crates" / SELF_TEST_CRATE / "src" / "classless.rs"
        classless.write_text(CLASSLESS_MATCHER, encoding="utf-8")
        classless_missing, classless_drifted, classless_warnings = check_layout(work)
        classless_found = "\n".join(
            classless_missing + classless_drifted + classless_warnings
        )
        classless_relative = f"crates/{SELF_TEST_CRATE}/src/classless.rs"
        if classless_relative not in classless_found:
            failures.append(
                f"a planted classless matcher in {classless_relative} was not "
                f"refused:\n{classless_found or '(clean)'}"
            )
        if "defines a classless path matcher" not in classless_found:
            failures.append(
                "a planted classless matcher was refused without naming the "
                f"classless branch:\n{classless_found or '(clean)'}"
            )
        classless.unlink()

        # The char-wise half of the classless control. The permissions rule
        # language answers the same question as the splitting languages but
        # never splits: it walks `&[char]` and compares `'*'`, `'?'` and `'/'`
        # one character at a time. A fingerprint keyed on `.split('/')` alone
        # returned False for it and the census stayed clean over a second
        # grammar, so the plant here is exactly that shape.
        charwise = work / "crates" / SELF_TEST_CRATE / "src" / "charwise.rs"
        charwise.write_text(CHARWISE_MATCHER, encoding="utf-8")
        charwise_missing, charwise_drifted, charwise_warnings = check_layout(work)
        charwise_found = "\n".join(
            charwise_missing + charwise_drifted + charwise_warnings
        )
        charwise_relative = f"crates/{SELF_TEST_CRATE}/src/charwise.rs"
        if charwise_relative not in charwise_found:
            failures.append(
                f"a planted char-wise matcher in {charwise_relative} was not "
                f"refused:\n{charwise_found or '(clean)'}"
            )
        if "defines a classless path matcher" not in charwise_found:
            failures.append(
                "a planted char-wise matcher was refused without naming the "
                f"classless branch:\n{charwise_found or '(clean)'}"
            )
        charwise.unlink()

        # The smallest shape: one `*` split, compared by prefix and suffix.
        # `replen-lsp`'s root marker is this shape, and neither of the two larger
        # fingerprints can see it, so without this case a deletion of the
        # prefix/suffix branch would leave the self-test green.
        prefix_suffix = work / "crates" / SELF_TEST_CRATE / "src" / "marker.rs"
        prefix_suffix.write_text(PREFIX_SUFFIX_MATCHER, encoding="utf-8")
        marker_missing, marker_drifted, marker_warnings = check_layout(work)
        marker_found = "\n".join(marker_missing + marker_drifted + marker_warnings)
        marker_relative = f"crates/{SELF_TEST_CRATE}/src/marker.rs"
        if marker_relative not in marker_found:
            failures.append(
                f"a planted prefix/suffix matcher in {marker_relative} was not "
                f"refused:\n{marker_found or '(clean)'}"
            )
        if "defines a classless path matcher" not in marker_found:
            failures.append(
                "a planted prefix/suffix matcher was refused without naming the "
                f"classless branch:\n{marker_found or '(clean)'}"
            )
        prefix_suffix.unlink()

        # The allowlist must keep working for a classless implementation: the
        # vault's symbol lookup carries the same markers and must stay green.
        # Without this case, a check that refused every classless carrier would
        # red the tree it is meant to protect.
        allowlisted = work / "crates" / "replen-vault" / "src" / "symbols.rs"
        allowlisted.write_text(CLASSLESS_MATCHER, encoding="utf-8")
        allowed_missing, allowed_drifted, allowed_warnings = check_layout(work)
        allowed_found = "\n".join(allowed_missing + allowed_drifted + allowed_warnings)
        if allowed_found:
            failures.append(
                "an allowlisted classless matcher in "
                f"crates/replen-vault/src/symbols.rs was refused:\n{allowed_found}"
            )
        allowlisted.unlink()
        allowlisted_missing, allowlisted_drifted, allowlisted_warnings = check_layout(
            work
        )
        if allowlisted_missing or allowlisted_drifted or allowlisted_warnings:
            failures.append(
                "the fixture with the allowlisted matcher removed is not clean:\n"
                + "\n".join(
                    allowlisted_missing + allowlisted_drifted + allowlisted_warnings
                )
            )

        # The permissions rule language is the other allowlisted classless
        # carrier, and it is the one the widened fingerprint had to learn. A
        # green here is what proves the widening did not red the matcher the
        # item exists to name.
        permissions = work / "crates" / "replen-permissions" / "src" / "pattern.rs"
        permissions.write_text(CHARWISE_MATCHER, encoding="utf-8")
        rules_missing, rules_drifted, rules_warnings = check_layout(work)
        rules_found = "\n".join(rules_missing + rules_drifted + rules_warnings)
        if rules_found:
            failures.append(
                "an allowlisted char-wise matcher in "
                f"crates/replen-permissions/src/pattern.rs was refused:\n{rules_found}"
            )
        permissions.unlink()

        # The LSP root marker is the third allowlisted classless carrier, and
        # the smallest. It has to stay green for the same reason.
        registry = work / "crates" / "replen-lsp" / "src" / "registry.rs"
        registry.write_text(PREFIX_SUFFIX_MATCHER, encoding="utf-8")
        marker_allowed = check_layout(work)
        if any(marker_allowed):
            failures.append(
                "an allowlisted prefix/suffix matcher in "
                "crates/replen-lsp/src/registry.rs was refused:\n"
                + "\n".join(functools.reduce(operator.iadd, marker_allowed, []))
            )
        registry.unlink()
        settled = check_layout(work)
        if any(settled):
            failures.append(
                "the fixture with the allowlisted matchers removed is not "
                "clean:\n" + "\n".join(functools.reduce(operator.iadd, settled, []))
            )

        # The unreadable half of the same control: a source the scan cannot
        # read is drift, not a file it quietly did not see. Without this case,
        # deleting the report and restoring `continue` would leave the
        # self-test green.
        unreadable = work / "crates" / SELF_TEST_CRATE / "src" / "zz_unreadable.rs"
        unreadable.write_bytes(b"\xff\xfe not utf-8\n")
        unreadable_missing, unreadable_drifted, unreadable_warnings = check_layout(work)
        unreadable_found = "\n".join(
            unreadable_missing + unreadable_drifted + unreadable_warnings
        )
        unreadable_relative = f"crates/{SELF_TEST_CRATE}/src/zz_unreadable.rs"
        if unreadable_relative not in unreadable_found:
            failures.append(
                f"an unreadable source in {unreadable_relative} was not refused:\n"
                f"{unreadable_found or '(clean)'}"
            )
        if "cannot be read by the glob census" not in unreadable_found:
            failures.append(
                "an unreadable source was refused without naming the scan:\n"
                f"{unreadable_found or '(clean)'}"
            )
        unreadable.unlink()
        readable_missing, readable_drifted, readable_warnings = check_layout(work)
        if readable_missing or readable_drifted or readable_warnings:
            failures.append(
                "the fixture with the unreadable source removed is not clean:\n"
                + "\n".join(readable_missing + readable_drifted + readable_warnings)
            )

        # The second member root, for the same reason as the glob census: a
        # check that scanned `crates/` only was green for a bench crate nobody
        # declared, which is how `benches/replen-perf` shipped hand-written. Plant
        # one beside the census's own bench crate and require the drift to name
        # the directory; then remove it and require the tree green again.
        stray = work / "crates" / "zzz-unregistered"
        (stray / "src").mkdir(parents=True, exist_ok=True)
        (stray / "Cargo.toml").write_text(
            '[package]\nname = "zzz-unregistered"\n', encoding="utf-8"
        )
        (stray / "src" / "lib.rs").write_text("", encoding="utf-8")
        stray_missing, stray_drifted, stray_warnings = check_layout(work)
        stray_found = "\n".join(stray_missing + stray_drifted + stray_warnings)
        if "crates/zzz-unregistered: not in the census" not in stray_found:
            failures.append(
                "a bench crate outside the census was not refused:\n"
                f"{stray_found or '(clean)'}"
            )
        shutil.rmtree(stray)
        bench_missing, bench_drifted, bench_warnings = check_layout(work)
        if bench_missing or bench_drifted or bench_warnings:
            failures.append(
                "the fixture with the stray bench crate removed is not clean:\n"
                + "\n".join(bench_missing + bench_drifted + bench_warnings)
            )

        # The member list is the other half of that control. The scan reads the
        # roots `Cargo.toml` declares, and the census constant is compared
        # against them - so a root added to the manifest and a crate planted
        # under it must red on the divergence, not wait for someone to update a
        # hand-kept tuple. Without this case, dropping the comparison and
        # keeping the scan would leave the self-test green.
        root_manifest = work / "Cargo.toml"
        root_original = root_manifest.read_text(encoding="utf-8")
        root_manifest.write_text(
            root_original.replace(
                'members = ["crates/*"]',
                'members = ["crates/*", "tools/*"]',
                1,
            ),
            encoding="utf-8",
        )
        tools_crate = work / "tools" / "zzz-unregistered"
        (tools_crate / "src").mkdir(parents=True, exist_ok=True)
        (tools_crate / "Cargo.toml").write_text(
            '[package]\nname = "zzz-unregistered"\n', encoding="utf-8"
        )
        (tools_crate / "src" / "lib.rs").write_text("", encoding="utf-8")
        root_missing, root_drifted, root_warnings = check_layout(work)
        root_found = "\n".join(root_missing + root_drifted + root_warnings)
        failures.extend(
            "a member root added to Cargo.toml: expected drift naming "
            f"{needle!r}, got:\n{root_found or '(clean)'}"
            for needle in (
                "Cargo.toml: [workspace].members declares",
                "tools/zzz-unregistered: not in the census",
                "WORKSPACE_MEMBER_ROOTS",
            )
            if needle not in root_found
        )
        shutil.rmtree(work / "tools")
        root_manifest.write_text(root_original, encoding="utf-8")
        if check_layout(work) != ([], [], []):
            failures.append(
                "the fixture with the planted member root removed is not "
                "clean; the member-list case changed something it did not put "
                "back"
            )

        # The workspace `forbid` is a claim about the root manifest, and the
        # per-crate check cannot see it: `[lints] workspace = true` stays true
        # when the root no longer declares anything to inherit. Delete the line,
        # and separately weaken it to `deny`, from the fixture root; the drift
        # must name the table, and the restored tree must be green again.
        forbid_line = f'unsafe_code = "{WORKSPACE_UNSAFE_LINT}"\n'
        lint_cases = (
            ("removed", root_original.replace(forbid_line, "", 1)),
            (
                "weakened to deny",
                root_original.replace(
                    f'unsafe_code = "{WORKSPACE_UNSAFE_LINT}"',
                    'unsafe_code = "deny"',
                    1,
                ),
            ),
        )
        for case, mutated in lint_cases:
            root_manifest.write_text(mutated, encoding="utf-8")
            lint_missing, lint_drifted, lint_warnings = check_layout(work)
            lint_found = "\n".join(lint_missing + lint_drifted + lint_warnings)
            if "[workspace.lints.rust] must declare" not in lint_found:
                failures.append(
                    f"the workspace forbid {case} from Cargo.toml was not "
                    f"refused:\n{lint_found or '(clean)'}"
                )
        root_manifest.write_text(root_original, encoding="utf-8")
        if check_layout(work) != ([], [], []):
            failures.append(
                "the fixture with the workspace lint restored is not clean; "
                "the forbid case changed something it did not put back"
            )

        # The lint reader's refusal arms are guards too. A root manifest that
        # cannot be read must be reported as drift, not raised out of the
        # check, and each of `[workspace]`, `[workspace.lints]` and
        # `[workspace.lints.rust]` must be refused when it is not a table.
        # Each shape is planted alone and the documented finding is required;
        # deleting an arm makes the call raise, which reds this test. A symlink
        # loop is an OSError for every uid, unlike a chmod that a privileged
        # runner would read anyway.
        root_manifest.unlink()
        root_manifest.symlink_to("Cargo.toml")
        unreadable_lint = workspace_lint_drift(work)
        if not any(
            "cannot read the workspace lint table" in finding
            for finding in unreadable_lint
        ):
            failures.append(
                "an unreadable Cargo.toml was not refused by the lint reader:\n"
                f"{unreadable_lint or '(clean)'}"
            )
        root_manifest.unlink()
        root_manifest.write_text(root_original, encoding="utf-8")

        lint_shapes = (
            ("[workspace]", 'workspace = "not a table"\n'),
            ("[workspace.lints]", '[workspace]\nlints = "not a table"\n'),
            ("[workspace.lints.rust]", '[workspace.lints]\nrust = "not a table"\n'),
        )
        for table, mutated in lint_shapes:
            root_manifest.write_text(mutated, encoding="utf-8")
            shape_drift = workspace_lint_drift(work)
            if not any(f"{table} is not a table" in finding for finding in shape_drift):
                failures.append(
                    f"a non-table {table} was not refused by the lint reader:\n"
                    f"{shape_drift or '(clean)'}"
                )
        root_manifest.write_text(root_original, encoding="utf-8")
        if workspace_lint_drift(work):
            failures.append(
                "the fixture with the lint tables restored is still refused; "
                "the lint-shape cases changed something they did not put back"
            )

        def plant(mutate: str) -> tuple[list[str], list[str], list[str]]:
            target.write_bytes(mutate.encode("utf-8"))
            return check_layout(work)

        def restore() -> None:
            target.write_bytes(original.encode("utf-8"))
            restored_missing, restored_drifted, restored_warnings = check_layout(work)
            if restored_missing or restored_drifted or restored_warnings:
                failures.append(
                    "the restored tree is not clean:\n"
                    + "\n".join(restored_missing + restored_drifted + restored_warnings)
                )

        def expect_drift(
            name: str,
            mutate: str,
            needles: tuple[str, ...],
            forbidden: tuple[str, ...] = (),
        ) -> None:
            changed_missing, changed_drifted, changed_warnings = plant(mutate)
            found = "\n".join(changed_missing + changed_drifted)
            failures.extend(
                f"{name}: expected drift naming {needle!r}, got:\n{found or '(clean)'}"
                for needle in needles
                if needle not in found
            )
            failures.extend(
                f"{name}: expected no drift naming {needle!r}, got:\n{found}"
                for needle in forbidden
                if needle in found
            )
            # Every planted drift also changes a byte `manifest()` owns, so the
            # render report must carry the diff. Dropping it would leave a crate
            # name with no line to act on, which is the failure this assertion
            # exists to catch.
            if "--- manifest()" not in found:
                failures.append(
                    f"{name}: expected the render diff (--- manifest()) in the "
                    f"report, got:\n{found or '(clean)'}"
                )
            if changed_warnings:
                failures.append(
                    f"{name}: expected no warning, got:\n" + "\n".join(changed_warnings)
                )
            restore()

        def expect_warning(name: str, mutate: str, needle: str) -> None:
            changed_missing, changed_drifted, changed_warnings = plant(mutate)
            found = "\n".join(changed_missing + changed_drifted)
            if changed_missing or changed_drifted:
                failures.append(
                    f"{name}: expected a warning only, got:\n{found or '(clean)'}"
                )
            warnings_text = "\n".join(changed_warnings)
            if needle not in warnings_text:
                failures.append(
                    f"{name}: expected warning naming {needle!r}, got:\n"
                    f"{warnings_text or '(no warnings)'}"
                )
            # A warning that lost its diff would still name the crate and the
            # class, but not the line `--force` would drop. Every warning is a
            # render report and carries the diff, so assert that here too.
            if "--- manifest()" not in warnings_text:
                failures.append(
                    f"{name}: expected the render diff (--- manifest()) in the "
                    f"warning, got:\n{warnings_text or '(no warnings)'}"
                )
            restore()

        def expect_single_drift(name: str, mutate: str, needle: str) -> None:
            changed_missing, changed_drifted, changed_warnings = plant(mutate)
            found = "\n".join(changed_missing + changed_drifted)
            if changed_missing:
                failures.append(f"{name}: expected no missing path, got:\n{found}")
            if len(changed_drifted) != 1:
                failures.append(
                    f"{name}: expected exactly one drift, got "
                    f"{len(changed_drifted)}:\n{found or '(clean)'}"
                )
            if needle not in found:
                failures.append(
                    f"{name}: expected drift naming {needle!r}, got:\n"
                    f"{found or '(clean)'}"
                )
            if changed_warnings:
                failures.append(
                    f"{name}: expected no warning, got:\n" + "\n".join(changed_warnings)
                )
            restore()

        manifest_name = f"crates/{SELF_TEST_CRATE}/Cargo.toml"

        # Every case above calls `check_layout` directly, so `--check`'s mapping
        # from drift to exit 1 and a DRIFT line is unpinned by them. A `main()`
        # that printed the line and exited 0, or exited 1 with no line, would
        # leave the gate green. Run the entry point over the same fixture.
        plant(
            original.replace(
                "[dependencies]\n",
                "[dependencies]\nhand-added.workspace = true\n",
                1,
            )
        )
        cli_output = io.StringIO()
        with contextlib.redirect_stdout(cli_output):
            cli_status = main(["--check", "--root", str(work)])
        cli_text = cli_output.getvalue()
        if cli_status != 1:
            failures.append(
                "the --check entry point did not exit 1 on a drifted fixture: "
                f"got {cli_status}\n{cli_text or '(no output)'}"
            )
        if f"DRIFT   {manifest_name}" not in cli_text:
            failures.append(
                "the --check entry point did not print a DRIFT line for "
                f"{manifest_name}:\n{cli_text or '(no output)'}"
            )
        restore()

        expect_drift(
            "a hand-added dependency",
            original.replace(
                "[dependencies]\n",
                "[dependencies]\nhand-added.workspace = true\n",
                1,
            ),
            (
                f"{manifest_name}: [dependencies] undeclared dependency hand-added",
                f"{manifest_name}: manifest() would rewrite the dependency tables",
                "[dependencies] hand-added is",
            ),
        )
        expect_drift(
            "a hand-added dev-dependency",
            original.replace(
                "[dev-dependencies]\n",
                '[dev-dependencies]\nhand-added = { path = "../hand-added" }\n',
                1,
            ),
            (
                (
                    f"{manifest_name}: [dev-dependencies] undeclared dev-dependency "
                    "hand-added"
                ),
                "[dev-dependencies] hand-added is",
            ),
        )
        expect_drift(
            "a hand-added build-dependency",
            original
            + '\n[build-dependencies]\nhand-added = { path = "../hand-added" }\n',
            (
                (
                    f"{manifest_name}: [build-dependencies] undeclared "
                    "build-dependency hand-added"
                ),
                "[build-dependencies] hand-added is",
            ),
        )
        expect_drift(
            "a declared dependency removed",
            original.replace("serde.workspace = true\n", "", 1),
            (
                f"{manifest_name}: [dependencies] missing declared dependency serde",
                "[dependencies] serde is missing",
            ),
        )
        expect_drift(
            "a dev-dependency removed",
            original.replace(
                'replen-testkit = { path = "../replen-testkit" }\n', "", 1
            ),
            (
                (
                    f"{manifest_name}: [dev-dependencies] missing internal "
                    "dev-dependency replen-testkit"
                ),
                "[dev-dependencies] replen-testkit is missing",
            ),
        )
        expect_drift(
            "a dependency with the wrong form",
            original.replace("serde.workspace = true\n", 'serde = "1"\n', 1),
            (
                f"{manifest_name}: [dependencies] declared dependency serde is",
                "[dependencies] serde is",
            ),
        )
        # The pinned form is a separate row class: it is written in the crate's
        # manifest rather than inherited from the root, and `--check` has to see
        # a hand edit to it as drift in both directions. The planted value is a
        # valid dependency, so only the comparison can notice.
        pinned_name = "crates/replen-wasm/Cargo.toml"
        pinned_path = work / pinned_name
        pinned_original = pinned_path.read_bytes().decode("utf-8")
        wasm = next(crate for crate in CRATES if crate.name == "replen-wasm")
        pinned_spec = dict(wasm.pinned)["wasmtime"]
        pinned_line = f"wasmtime = {pinned_spec}\n"
        if pinned_line not in pinned_original:
            failures.append(
                f"the generated {pinned_name} does not carry the wasmtime pin "
                f"the census writes: {pinned_line!r}"
            )
        else:
            pinned_path.write_text(
                pinned_original.replace(pinned_line, 'wasmtime = "51"\n', 1)
            )
            pinned_missing, pinned_drifted, pinned_warned = check_layout(work)
            pinned_found = "\n".join(pinned_missing + pinned_drifted)
            failures.extend(
                f"a hand-edited pinned dependency: expected drift naming "
                f"{needle!r}, got:\n{pinned_found or '(clean)'}"
                for needle in (
                    f"{pinned_name}: [dependencies] pinned dependency wasmtime",
                    "pinned dependency wasmtime is",
                    "--- manifest()",
                )
                if needle not in pinned_found
            )
            if pinned_warned:
                failures.append(
                    "a hand-edited pinned dependency: expected no warning, got:\n"
                    + "\n".join(pinned_warned)
                )
            pinned_path.write_text(pinned_original)
            if check_layout(work) != ([], [], []):
                failures.append(
                    "the restored replen-wasm manifest is not clean; the pinned "
                    "case changed something it did not put back"
                )
        expect_drift(
            "a target-scoped dependency",
            original
            + "\n[target.'cfg(unix)'.dependencies]\n"
            + 'hand-added = { path = "../hand-added" }\n',
            (
                (
                    "dependency hand-added is declared under "
                    "[target.'cfg(unix)'.dependencies]"
                ),
                f"{manifest_name}: manifest differs outside the dependency tables",
            ),
        )
        expect_drift(
            "two drifts in one run",
            original.replace(
                "[dependencies]\n",
                "[dependencies]\nhand-added.workspace = true\n",
                1,
            ).replace(
                "[dev-dependencies]\n",
                '[dev-dependencies]\nother-added = { path = "../other-added" }\n',
                1,
            ),
            (
                "[dependencies] undeclared dependency hand-added",
                "[dev-dependencies] undeclared dev-dependency other-added",
            ),
        )
        expect_drift(
            "a workspace-inherited row the root declares",
            original.replace(
                "[dev-dependencies]\n",
                "[dev-dependencies]\ntoml.workspace = true\n",
                1,
            ),
            ("[dev-dependencies] toml is",),
            forbidden=(
                f"{manifest_name}: [dev-dependencies] undeclared dev-dependency toml",
            ),
        )
        expect_drift(
            "a workspace-inherited row the root does not declare",
            original.replace(
                "[dependencies]\n",
                "[dependencies]\nunknown.workspace = true\n",
                1,
            ),
            (
                f"{manifest_name}: [dependencies] undeclared dependency unknown",
                "(no workspace declaration in Cargo.toml)",
            ),
        )
        expect_drift(
            "a reordered dependency",
            original.replace(
                "serde.workspace = true\nserde_json.workspace = true\n",
                "serde_json.workspace = true\nserde.workspace = true\n",
                1,
            ),
            ("manifest() writes the same tables, but the bytes differ",),
        )
        expect_drift(
            "a missing trailing newline",
            original.rstrip("\n"),
            ("manifest() writes the same tables, but the bytes differ",),
        )
        expect_drift(
            "a CRLF manifest",
            original.replace("\n", "\r\n"),
            (
                (
                    f"{manifest_name}: manifest() writes the same tables, but the "
                    "bytes differ"
                ),
                "--force",
            ),
            forbidden=(
                "comment-only difference",
                "does not inherit the workspace lints",
            ),
        )
        expect_drift(
            "a trailing space on a code line",
            original.replace(
                "serde.workspace = true\n", "serde.workspace = true \n", 1
            ),
            (
                (
                    f"{manifest_name}: manifest() writes the same tables, but the "
                    "bytes differ"
                ),
                "--force",
            ),
            forbidden=("comment-only difference",),
        )
        # A trailing space on the `[lints]` line is a byte `--force` would
        # rewrite, so the render check reports it. The inheritance is still
        # present when the table is parsed; the old substring search called it
        # missing and added a second, false finding beside the real one.
        expect_drift(
            "a trailing space on the [lints] line",
            original.replace("[lints]\n", "[lints] \n", 1),
            (
                (
                    f"{manifest_name}: manifest() writes the same tables, but the "
                    "bytes differ"
                ),
            ),
            forbidden=("does not inherit the workspace lints",),
        )
        expect_drift(
            "a hand-written non-dependency table",
            original + '\n[lints.clippy]\nall = "warn"\n',
            ("manifest differs outside the dependency tables",),
        )
        expect_warning(
            "a comment-only difference",
            original + "# a comment manifest() cannot emit\n",
            f"{manifest_name}: comment-only difference",
        )
        expect_warning(
            "a trailing comment on a code line",
            original.replace(
                "serde.workspace = true\n", "serde.workspace = true # why\n", 1
            ),
            f"{manifest_name}: comment-only difference",
        )
        expect_warning(
            "a comment on the [lints] line",
            original.replace("[lints]\n", "[lints] # why\n", 1),
            f"{manifest_name}: comment-only difference",
        )
        # A bare CR and a BOM both decode as UTF-8 and then fail TOML. That
        # parse failure is the one finding: a render diff over a document whose
        # grammar is unknown, or a lint search over the same bytes, would add a
        # second finding about a different question.
        expect_single_drift(
            "a bare-CR manifest",
            original.replace("\n", "\r"),
            f"{manifest_name}: not valid TOML",
        )
        expect_single_drift(
            "a UTF-8 BOM manifest",
            "\ufeff" + original,
            f"{manifest_name}: not valid TOML",
        )
    finally:
        try:
            shutil.rmtree(work)
        except OSError as error:
            print(
                f"self-test: could not remove its fixture {work}: {error}",
                file=sys.stderr,
            )
            raise SystemExit(2) from error

    if failures:
        for failure in failures:
            print(f"FAIL  {failure}", file=sys.stderr)
        return 1
    print(
        "ok: the dependency, render, lint, glob and layout checks red on a hand "
        f"edit and green on the census ({len(CRATES)} crates)"
    )
    return 0


def main(argv: list[str]) -> int:
    """Run the census command `argv` names, and return its exit code."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="report drift only")
    parser.add_argument(
        "--force",
        action="store_true",
        help="rewrite the census-owned manifests; never touches a crate's source",
    )
    parser.add_argument("--list", action="store_true", help="print the census")
    parser.add_argument(
        "--self-test",
        action="store_true",
        help="prove the dependency comparison on a generated fixture tree",
    )
    parser.add_argument("--root", default=".", help="workspace root")
    args = parser.parse_args(argv)

    if args.self_test:
        return self_test()

    if args.list:
        for crate in CRATES:
            print(f"{crate.name:<20} {crate.kind:<4} {crate.summary}")
        print(f"\n{len(CRATES)} crates")
        return 0

    root = Path(args.root).resolve()
    if not (root / "Cargo.toml").exists():
        print(f"no Cargo.toml in {root}", file=sys.stderr)
        return 2

    names = [crate.name for crate in CRATES]
    duplicates = {name for name in names if names.count(name) > 1}
    if duplicates:
        print(f"duplicate crate names: {sorted(duplicates)}", file=sys.stderr)
        return 2

    if args.check:
        missing, drifted, warned = check_layout(root)
        for path in missing:
            print(f"MISSING {path}")
        for path in drifted:
            print(f"DRIFT   {path}")
        for path in warned:
            print(f"WARN    {path}")
        if missing or drifted:
            return 1
        if warned:
            print(
                f"ok: {len(CRATES)} crates match the census; {len(warned)} warning(s)"
            )
        else:
            print(f"ok: {len(CRATES)} crates match the census")
        return 0

    created = 0
    for crate in CRATES:
        directory = root / crate.root / crate.name
        manifest_path = directory / "Cargo.toml"
        source_path = directory / (
            "src/main.rs" if crate.kind == "bin" else "src/lib.rs"
        )
        directory.mkdir(parents=True, exist_ok=True)
        (directory / "src").mkdir(exist_ok=True)
        if args.force or not manifest_path.exists():
            manifest_path.write_text(manifest(crate), encoding="utf-8")
            created += 1
        if not source_path.exists():
            source_path.write_text(source(crate), encoding="utf-8")
            created += 1

    print(f"{len(CRATES)} crates in the census; {created} files created")
    if created:
        print("run `cargo build --workspace` to generate Cargo.lock")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
