#!/bin/sh
# The offline gate: no network, no model, no exceptions.
#
# "No network" is a claim about the *steps*, not about cargo. Every step must
# pass without reaching the internet, which is why `--locked` is on every cargo
# invocation: a lock that matches the tree means nothing is resolved. It does
# **not** mean a new dependency cannot be added - `cargo add` fetches once, the
# lock records it, and the gate then runs offline against the local cache. An
# implementer read this line as "cannot add a crate" and shipped an item missing
# half its work because of it, so it is spelled out here rather than implied.
#
# What is actually forbidden is a step that reaches the network at *run* time: a
# test that calls a real provider, a tool that fetches a page, a fixture that
# downloads. Those fail on an aeroplane and are wrong even when they pass.
#
# That claim is enforced, not merely stated: the test step runs inside a network
# namespace (`unshare -n`, or a user and network namespace with `--keep-caps`
# where the host needs one), with loopback up and no route out, so a test that
# reaches the internet or a model fails. A host where neither form works is this
# gate's cannot-run (2), never a green gate over an unguarded step.
#
# Contract (SPEC.md section 12): a later gate over a red earlier gate is
# meaningless, so this script stops at the first red step.
#
# The output is a digest: one line per step, and the full log of a step only
# when that step fails. Sixty crates must not scroll a terminal.
#
# Exit codes
#   0  clean
#   1  a violation
#   2  the gate could not run: a required tool is missing, or a step reported
#      that it could not run. A step says so by exiting 2, and `run_step`
#      carries that code here instead of reporting it as a violation.
#
# A missing tool is exit 2 and never green: a skip is not a pass.
#
# The helpers live in lib.sh, shared with integration.sh and live.sh, so the
# three gates cannot drift apart on what an exit code means.

set -eu

CDPATH=
# shellcheck source=scripts/gates/lib.sh
. "$(dirname -- "$0")/lib.sh"
cd "$ROOT"

require cargo
# `pyproject.toml` requires Python 3.14 and R2.30b's source does not parse below
# it. The check resolves and pins the one interpreter every later step uses; a
# 3.13 `python3` is this host's cannot-run (2), never a violation of the tree.
# It also owns the missing-interpreter answer: a pre-emptive `require python3`
# here would fire first and take this branch away. See `require_python_314` in
# lib.sh for why it is a prerequisite and not a step.
require_python_314
# The skills check asks git which files the repository keeps, because a
# retirement reason has to name one. A host without git must stop here, at
# exit 2, instead of letting that step report a violation it never found.
require git
require rustfmt
require cargo-clippy
# `cargo doc` shells out to rustdoc, which a minimal toolchain can omit. The
# step's question - is every doc comment clean? - cannot be asked without it,
# so a host that lacks it is this gate's cannot-run (2), never a violation of
# the tree.
require rustdoc

# Disk headroom is the same kind of prerequisite. A single offline gate on
# this tree changed `target` from 687,267,370 bytes to 14,133,730,065 bytes:
# a 12.52 GiB delta. Its largest file is the 335,392,280-byte daemon binary
# at `target/debug/build/replen-daemon`, and the rustdoc tree is 146 MiB. The
# 100k-node graph fixture writes a 26 MiB database under the test temp
# directory. The root bound is that measured delta plus a 2.48 GiB margin:
# 15 GiB.
#
# Root `df` is a cross-check, not the measurement. It read 17,079,368 KiB
# free before the gate and 35,743,240 KiB after, because R2.39's merge gate
# ran in the coord worktree at the same time and its target cache was
# cleaned during the run. The `target` delta belongs to this gate alone.
#
# The temp bound is 4 GiB. The failure it exists to prevent was a
# `SqliteFailure(SystemIoFailure, "disk I/O error")` at 3.2 GiB free on the
# 16 GiB `/tmp` tmpfs, with `TMPDIR` unset. `TMPDIR` is not the test root:
# `fixed_test_env` removes it for every test step, and `replen_testkit::root()`
# reads `REPLEN_TEST_TMPDIR` first and otherwise joins `opencode` under the
# process temporary directory, which is `/tmp` once `TMPDIR` is gone. Lanes
# and reviewers do set `TMPDIR`, so the probe must read the environment the
# tests do - `REPLEN_TEST_TMPDIR` if it is set, `/tmp` otherwise, never
# `TMPDIR`. That is the filesystem the tests actually write, and 4 GiB is
# the 3.2 GiB floor rounded up; the 100k fixture's own 26 MiB is far below
# it. The temp `df` cross-check read 10,393,628 KiB before and 10,166,572
# KiB after on this host, with the fixtures removed as they finish.
#
# The 34 GiB bus error that filed this item happened while two gates shared
# the root filesystem. It is a failure point under concurrency, not a single
# gate's peak, so it is not the bound.
#
# Every filesystem the gate writes is measured. `target/gates` is on the
# checkout's filesystem, and the test step's fixtures land under the test
# root - `REPLEN_TEST_TMPDIR` when the harness declares one, `/tmp` otherwise.
# A host with a separate `/tmp` tmpfs can be full while the checkout is not.
#
# The build's filesystem is not always the checkout's. Every lane in this
# workspace exports `CARGO_TARGET_DIR=/var/tmp/<id>-buildcache`, and cargo
# writes the build there, so a probe that measured `$ROOT/target` asked about a
# filesystem nothing was filling. H8.119's reviewer proved the shape: with
# `CARGO_TARGET_DIR` on a 256 KiB tmpfs filled to 100%, the probe printed a
# pass, the gate proceeded, `cargo` failed inside a step, and the gate reported
# a **violation** - the exact misreading the cannot-run contract exists to
# prevent, and the shape of the five times disk exhaustion killed a merge
# mid-gate on 2026-11-28.
#
# A missing `df` is this gate's cannot-run (2): the question cannot be asked.
require df
MIN_FREE_KIB_TARGET=$((15 * 1024 * 1024))
MIN_FREE_KIB_TEMP=$((4 * 1024 * 1024))

# require_disk_headroom <path> <what> <minimum-kib>
#
# `df -Pk` is the portable form: one line per filesystem, 1024-byte blocks,
# and the available count is the fourth field. The last line is the one for
# the path, because `-P` refuses to wrap it.
require_disk_headroom() {
    path=$1
    what=$2
    minimum=$3
    report=$(df -Pk -- "$path" 2>/dev/null) ||
        cannot_run "df could not measure the free space on $what ($path)"
    line=$(printf '%s\n' "$report" | tail -n 1)
    available=$(printf '%s\n' "$line" | {
        read -r _ _ _ field _
        printf '%s\n' "$field"
    })
    case "$available" in
    '' | *[!0-9]*)
        cannot_run "df did not report an available-block count for $what ($path): $line"
        ;;
    esac
    if [ "$available" -lt "$minimum" ]; then
        cannot_run "$what ($path) has $available KiB free; the gate requires at least $minimum KiB"
    fi
}

require_disk_headroom "$LOG_DIR" \
    "the filesystem holding target/gates" "$MIN_FREE_KIB_TARGET"
# The build directory, resolved the way cargo resolves it rather than the way a
# reader might guess. Unset or empty means `$ROOT/target`; a relative value is
# relative to the directory cargo runs in, and that is `$ROOT` because the gate
# `cd`s there before any step. A probe that resolved a different path than the
# build uses would be the same bug with more code, so the two rules above are
# the whole resolution and nothing else is inferred from the value.
#
# The directory is created when it is absent, for the reason the test root
# below is: `df` answers about a path that exists, and `cargo` creates this
# directory itself on its first build. A build directory the gate cannot create
# is a build that cannot run, which is 2 and not the first step's failure.
#
# A lane that leaves `CARGO_TARGET_DIR` unset measures the checkout's
# filesystem twice. That is correct - both probes are about the same disk - and
# it costs one `df`.
if [ -n "${CARGO_TARGET_DIR:-}" ]; then
    build_dir=$CARGO_TARGET_DIR
    case "$build_dir" in
    /*) ;;
    *) build_dir="$PWD/$build_dir" ;;
    esac
    build_what="the filesystem holding the build directory CARGO_TARGET_DIR names"
else
    build_dir=$ROOT/target
    build_what="the filesystem holding the build directory (CARGO_TARGET_DIR is unset)"
fi
# Only a directory that is not there is created, so a path that exists is
# measured as it is: on a full filesystem the measurement is the better refusal,
# because it says how short the disk is rather than only that a directory would
# not appear. The kernel's own words are carried when the creation does fail.
if [ ! -d "$build_dir" ]; then
    if ! build_dir_error=$(mkdir -p "$build_dir" 2>&1); then
        cannot_run "cannot create the build directory $build_dir, which is where cargo writes the build: $build_dir_error"
    fi
fi
require_disk_headroom "$build_dir" "$build_what" "$MIN_FREE_KIB_TARGET"
# The test root, not TMPDIR: `fixed_test_env` removes TMPDIR, and the testkit
# reads REPLEN_TEST_TMPDIR first, then joins `opencode` under `/tmp`. Create the
# declared root because `root()` does create_dir_all; a root that cannot be
# created is the gate's cannot-run (2).
test_root=${REPLEN_TEST_TMPDIR:-/tmp}
if [ -n "${REPLEN_TEST_TMPDIR:-}" ]; then
    mkdir -p "$test_root" ||
        cannot_run "cannot create the test root REPLEN_TEST_TMPDIR names: $test_root"
fi
require_disk_headroom "$test_root" \
    "the filesystem holding the test temp root" "$MIN_FREE_KIB_TEMP"
# `env` builds the fixed test environment (`fixed_test_env` below), and the
# skills step already runs through it. A host without env must stop here, at
# exit 2, instead of letting the test step report a violation it never found.
require env
# Two later steps read their logs with grep: `retrieval.sh` counts the golden
# totals and `exit_codes_test.sh` asserts the stderr contract. `retrieval.sh`
# asks for grep itself now, but the exit-code test's helpers read their own logs
# at this level too, and a step that found no grep would report a failure it
# never examined; ask here as well, where the answer is the gate's cannot-run
# (2). The unsafe census does not need it: `scripts/gates/unsafe.py` owns both of
# its claims, including the exemption, and reads the manifests itself.
require grep

# The no-network posture is a property of the *test step*, not of this file's
# prose. A test that reaches the internet used to pass and the gate printed OK:
# `replen-testkit`'s guards are a guardrail *inside* the suite, and a test that
# never calls them reaches a socket freely. The step therefore runs inside a
# network namespace with no route out.
#
# Loopback is up, and that is deliberate. `crates/replen-cli/src/run.rs` documents
# the offline wire test as a listener on `127.0.0.1` - a real socket, no
# internet - and two of its tests do exactly that. A namespace with loopback
# down fails them, and a gate that reds its own suite is not a guard. So the
# guard is *routing*: the probe brings loopback up and asks the route table for
# a documented address. A form with loopback up and no route out is accepted;
# anything else is rejected rather than trusted because `unshare` exited 0.
#
# `unshare -n` needs CAP_SYS_ADMIN. Where the host denies it, the user
# namespace is what is needed, and `--keep-caps` is the flag that makes the
# setup possible: without it an exec by a non-root uid drops every capability,
# so `ip` cannot bring loopback up. The capabilities are then removed again
# before the suite runs - `setpriv --bounding-set=-all ...` - because the
# user-namespace root's extra privilege is CAP_DAC_OVERRIDE, and two
# `replen-addons` tests assert that a write into a read-only directory fails.
# Measured on this host: with the capabilities left in place those two tests
# pass a write they should have refused, so the drop is what keeps the suite
# honest.
#
# A mechanism that cannot run is this gate's cannot-run (2) naming it, never a
# green gate over an unguarded step: an offline gate that cannot refuse a route
# is not an offline gate.
require unshare
require ip
require setpriv

# The probe is shell and `ip`, not Python, and that is load-bearing: it is a
# prerequisite of the gate rather than a step, so it must not depend on the
# interpreter a step is proving. The `exit_codes_test.sh` pin case replaces
# `python3` with a stand-in that answers only `--version`; a probe that called
# `python3` would report that stand-in as a missing network mechanism.
net_probe() {
    "$@" sh -c 'ip link set lo up 2>/dev/null || exit 1
        ip route get 192.0.2.1 >/dev/null 2>&1 && exit 1
        exit 0' 2>/dev/null
}

network_isolation=
network_how=
# The first form is preferred: no user namespace, so the caller's uid is the one
# the tests see and every permission-refusal test keeps its meaning.
if unshare -n sh -c ':' 2>/dev/null && net_probe unshare -n; then
    network_isolation="unshare -n"
    network_how="a network namespace (unshare -n)"
elif unshare --user --map-current-user --keep-caps --net sh -c ':' 2>/dev/null &&
    net_probe unshare --user --map-current-user --keep-caps --net; then
    network_isolation="unshare --user --map-current-user --keep-caps --net"
    network_how="a user and network namespace, caller uid, loopback up, no route"
else
    cannot_run "the offline gate cannot isolate the test step's network: neither 'unshare -n' nor 'unshare --user --map-current-user --keep-caps --net' gives a namespace with loopback up and no route out, and an unisolated test step lets a test reach the internet or a model"
fi
printf '  %-24s%s\n' "network" "$network_how"

# **Every interpreter invocation in this file runs under `fixed_test_env`**
# (lib.sh): the steps below, and the `$(...)` preamble that resolves `$workspace`
# before any step exists. The property is about the interpreter, not about which
# module a script imports: a `PYTHONPATH` entry shadows *any* import, stdlib
# included. `python3 scripts/scaffold.py --check` dies on a shadowed `tomllib`
# exactly as `.venv/bin/pytest` dies on a shadowed `_pytest`, and
# `python3 scripts/coord/workspace.py` dies on a shadowed `pathlib`. That one is
# the gate's cannot-run (2) rather than a violation, and it runs *between* steps
# rather than before them: the substitution stands after the census-side steps
# and before `board`, so a `pathlib` shadow prints those steps ok (six of them
# when this was measured) and then exits 2 without ever reaching `board`.
# `run_step` is what narrows a status into a verdict - 2 is CANNOT RUN, any
# other nonzero is FAIL - and a line outside `run_step` is outside that
# narrowing, which is why the `|| exit 2` is written there explicitly and why
# nothing above it was ever read as a verdict on the tree. The wrapper costs one
# `env` exec, and a site left bare would make this gate immune only to the
# `PYTHONPATH` somebody happened to observe, which is immunity by luck. This is
# the release gate, so a red that depends on the invoking shell either discards
# a landing or teaches the owner to distrust a gate that is correct (H8.155;
# H8.152 for the same hole in `scoped.sh`, H8.55 for the `test` step).
#
# Read top to bottom, this file has exactly one interpreter invocation outside a
# `run_step`: the `$workspace` substitution in the preamble, and it is wrapped
# too. Everything else that is not a wrapped step is `git`, `printf`, a
# `sed`/`grep` over a log, or cargo.
#
# There is one invocation the file does not own and does not wrap:
# `require_python_314` (lib.sh) asks `"$python3_bin" --version` bare, before any
# step exists. It is a deliberate exception rather than an omission - `--version`
# imports nothing from the caller's `PYTHONPATH` (measured: a shadowed stdlib
# module leaves it at exit 0, because the interpreter answers the flag before it
# runs any import), and a wrapped `--version` could not be proven either way,
# since a shadow that broke it would be a gate that cannot start. The item that
# asserts "every interpreter invocation" therefore means every invocation in this
# file; the floor's own is enumerated here so the claim is a count, not a hope.
#
# Six shell steps are wrapped as a whole because the script they run execs an
# interpreter itself and clearing the environment at the parent is what reaches
# it: `workflow.sh` (`workspace.py` and `workflow_test.py`), `exit_codes_test.sh`
# (its fixture helpers and the `python3` it shims), `security.sh` (its corpus and
# control censuses), `records.sh` (`scripts/gates/records.py`), `parity.sh`
# (`exec python3 scripts/gates/parity.py`, once per record) and `v0.1.sh` (its
# corpus checker and its mock-provider runner). A wrapper at
# the parent is one `env` for the whole script; wrapping the inner `run_step`s
# would need every one of those scripts to know about this gate.
#
# The steps that stay bare, each for a reason and not by omission:
#   - `skills` is `cargo run -p replen-cli`, `format`/`lint`/`rustdoc` are cargo
#     subcommands, `evals` is `cargo test` over a crate whose suites spawn no
#     interpreter, and `doctor` is `cargo run -- doctor`, which reads the
#     sandbox launcher and no Python at all. None of them starts an interpreter,
#     so none has a `sys.path` to clear.
#   - `golden retrieval` runs `retrieval.sh`, which applies `fixed_test_env` to
#     its own cargo test itself; wrapping here would compose two wrappers for
#     one need.
#   - `ty (python, scripts)` and `ruff (python, scripts)` take `python_env()`
#     inside `ty.sh` and `ruff.sh`, for the same reason and with the same
#     objection to a second wrapper.
#   - `test` already carries `fixed_test_env` at its own site.
#
# `lsp` is a cargo test and is wrapped anyway, because its fixture suite spawns
# a `python3` server (`crates/replen-lsp/tests/support/mod.rs`) that imports the
# stdlib. Measured: under a shadowing `json.py` the bare step exits 101 with 11
# of 15 fixture tests failing, and the wrapped step exits 0. A cargo step is not
# bare by being cargo; it is bare when nothing under it starts an interpreter.

# ---------------------------------------------------------------- the gate

run_step "census" fixed_test_env python3 scripts/scaffold.py --check
# The census's own test. `--check` above proves the tree matches the census;
# this proves the check can tell a hand-added dependency from a declared one,
# because it read one direction only for months. P1.8h, A6.20c and A6.20d each
# lost a manifest entry after a green `--check`: the entry a `--force` would
# erase was exactly the entry nothing looked at. A test nobody runs is not a
# test, so the fixture self-test is a step.
run_step "census self-test" fixed_test_env python3 scripts/scaffold.py --self-test
# The old workspace name is gone. The flip renamed the tree and H8.115g removed
# the fallback, so a tracked file that still spells a path under the retired
# name reads a directory that does not exist; it fails with its file and line.
# The board, the records and the vault are exempt: a row, an ADR and a vault
# note name the old tree as history, and history is not a reader. The needle is
# path-aware, so a hostname URL is green (the character before the slash is not
# a path boundary) and an identifier such as `replen_runtime.ai` has no slash to
# match. The check and its controls are one step because a guard nobody has
# watched refuse may be refusing nothing.
run_step "workspace census" fixed_test_env sh -c \
    'python3 scripts/gates/workspace_census.py --check && python3 scripts/gates/workspace_census.py --self-test'
run_step "ownership" fixed_test_env python3 scripts/gates/ownership.py
# Every item carries a `skills:` field naming what an implementer should load.
# For five milestones that field named 122 documents nobody had written, and
# the reader could not tell a skill that was never written from one that was
# lost. This step makes the field a claim: a name with no workspace
# `skills/<name>/
# SKILL.toml` is red, unless `scripts/gates/skills-allow.toml` retires it with a
# written reason.
run_step "skills named" fixed_test_env python3 scripts/gates/skills.py
# Existence is not validity. A `SKILL.toml` that the parser refuses is
# installed for nobody, and the existence check above would still pass because
# the directory is there. `replen skills validate` is the parser's own answer, so
# a malformed shipped skill reddens the gate instead of disappearing from the
# catalog quietly.
#
# The verb reads the user's global layer as well as the workspace, so the
# operator's `~/.config/replen/skills` could make the gate green or red for a
# reason this tree did not cause. Point `XDG_CONFIG_HOME` at a scratch
# directory: an absolute value wins over `HOME` in `global_skills_dir`, so the
# global layer is absent and `HOME` is left alone for `cargo`'s own cache.
skills_home="${ROOT}/target/gates/skills-home"
mkdir -p "$skills_home" ||
    cannot_run "cannot create the skills scratch directory: $skills_home"
run_step "skills" env XDG_CONFIG_HOME="$skills_home" cargo run -q -p replen-cli --locked -- skills validate
# And the controls for that step, because a refusal nobody has watched fire may
# be refusing nothing. Twenty-seven small trees under the fixture root, each one
# a case the check must get right, run against the real script. The last three
# deny the gate a usable git - absent, not executable, and pointed at a
# directory that is not a repository - and only 2 is an honest answer to any.
run_step "skills controls" fixed_test_env python3 scripts/gates/skills_test.py
# `--todo-dir` is explicit: with no argument the board resolves its root by
# walking up and prefers the coordinator's worktree, so from a lane this step
# validated the coordinator's 167 items while the lane's own board was never
# read. The gate must judge the tree it runs in. `workspace.py` is the one
# implementation of the workspace name. It is a global option, so it comes
# before the subcommand.
workspace=$(fixed_test_env python3 scripts/coord/workspace.py) || exit 2
run_step "board" fixed_test_env python3 scripts/coord/dispatch.py --todo-dir "$workspace/todo" validate
# The suite measures its own registration before it runs a case: a `@test`
# decorator below `sys.exit(main(...))` never executes, and the runner used to
# report a pass over every test but that one. A file that declares a test it
# cannot run is exit 1 here, naming the counts and the test, so the step below
# speaks for the whole file rather than for the part of it that ran.
run_step "board tests" fixed_test_env python3 scripts/coord/dispatch_test.py
# The workflow documents under the workspace's `workflows/` name commands,
# gates, skills and
# roles that must exist, and their layer resolution must round-trip. That
# checker was in A6.20's evidence list and no gate ran it, so a regression in a
# shipped workflow could merge green. It runs beside the board because it is the
# same claim about the same records. The wrapper is what makes a missing
# shipped document exit 2; the checker alone calls that legitimate.
run_step "workflow tests" fixed_test_env bash scripts/gates/workflow.sh
run_step "evidence tests" fixed_test_env python3 scripts/coord/evidence_test.py
run_step "brief" fixed_test_env sh -c "python3 scripts/coord/brief.py F0.12 >/dev/null"
run_step "commit format" fixed_test_env python3 scripts/check_commit_msg_test.py

# The prompt gate: the six defects S5.12 derives from the research, plus the
# `replen-prompt` header and the pinned FNV-1a fingerprint. A prompt is read on
# every turn and the agent prompts and capability descriptions were written by
# hand, so this is the step that stops the rewrite decaying. It is a plain
# Python step with no cargo dependency, and it sat in S5.12's evidence list
# while no `run_step` named it: a planted `be thorough` in `prompts/plan.md`
# left this gate green because nothing here ran the checker. A gate that
# nothing runs is a document.
run_step "prompts" fixed_test_env python3 scripts/gates/prompts.py
# And its controls, beside it: one planted defect per case, each requiring exit
# 1 with that defect's own code, plus a clean tree at 0 and a tree with no
# corpus at 2. A checker that reddened on nothing would pass the step above.
run_step "prompts controls" fixed_test_env python3 scripts/gates/prompts_test.py

# A test fixture under `/tmp` is a leak with a delay on it: `/tmp` here is a
# 16 GiB quota'd tmpfs, and a suite that made one directory per test and never
# removed it filled it once, taking a session down with `EDQUOT` on an unrelated
# write. `replen_testkit::tempdir` is the one place that names the process
# temporary directory, and this step asserts the count is exactly one so a new
# site cannot reintroduce the leak. The rule was written down before the leak
# happened; a rule nothing reads is a rule that decays.
run_step "tmpdir" fixed_test_env python3 scripts/gates/tmpdir.py
# And its controls, beside it: one planted defect per case, each requiring exit
# 1 whose message names the file and the function of the site it found. The
# checker carries a three-shape classification with an exemption table, and
# every one of its refusals had been proved only by hand in a review verdict -
# a proof that is deleted with the worktree. A rule nobody has watched refuse
# may be refusing nothing.
run_step "tmpdir controls" fixed_test_env python3 scripts/gates/tmpdir_test.py

# ADR-0010 makes dependency documentation derived and disposable: it lives
# under the workspace's `index/` beside the code graph and never enters git.
# That rule was
# written down before the index existed, and a rule nothing reads is a rule that
# decays. The step refuses a tracked path under the workspace `index/`
# (including a staged
# `git add -f`) and refuses when the `.gitignore` line that covers the directory
# is gone; `deps_test.py` proves both refusals on a scratch repository.
run_step "deps" fixed_test_env python3 scripts/gates/deps.py
run_step "deps tests" fixed_test_env python3 scripts/gates/deps_test.py

# The workspace forbids `unsafe`. Exactly one crate opts out, because applying
# a landlock ruleset is syscalls, and it declares `deny` itself. Both claims -
# exactly one manifest declares the exemption and that manifest is
# `replen-sandbox-exec`, and no other crate's source uses the keyword - belong to
# `scripts/gates/unsafe.py`. The step is a plain `run_step`, so there is one
# owner and one exit mapping: the script's 1 is the gate's violation and its 2
# is the gate's cannot-run, which `run_step` carries rather than folding into 1.
#
# The keyword is a word, not a block. A keyword list such as
# `["async", "const", "unsafe", "mut"]` is a string literal, and so is a test
# fixture that spells what it refuses; a grep over the source cannot tell either
# from `unsafe { ... }`. `scripts/gates/unsafe.py` lexes the source far enough
# to blank normal, byte and raw string literals while keeping every newline, so
# the refusal still names the line a reader sees. Comments are copied through:
# prose that spells `unsafe` is still a claim about the code, and the census has
# always counted it. The self-test below drives both directions.
run_step "unsafe census" fixed_test_env python3 scripts/gates/unsafe.py
# The controls for that census, beside it: a keyword string and a raw string
# stay clean, a real block and a doc comment red, the exemption has to be
# exactly the one crate, and an unreadable manifest is a cannot-run. A census
# that only ran the clean direction would pass for a scanner that read nothing.
run_step "unsafe census self-test" fixed_test_env python3 scripts/gates/unsafe_test.py

run_step "format" cargo fmt --all --check
run_step "lint" cargo clippy --workspace --all-targets --locked -- -D warnings
# A doc comment is code too. `rustdoc::broken_intra_doc_links` is a warning,
# not an error, and clippy above does not see it: a workspace can be lint-clean
# while its documentation points at items that do not exist. With
# `RUSTDOCFLAGS=-Dwarnings` any rustdoc warning reddens this step, so a broken
# link is caught here rather than by the next reader. `--no-deps` keeps the
# judgment on this tree's crates; a dependency's docs are not ours to fix.
# H8.95a-d cleaned the findings that existed when the step was added.
run_step "rustdoc" env RUSTDOCFLAGS=-Dwarnings cargo doc --workspace --no-deps --locked
# A doc comment is code in one more way: a `compile_fail` fence is a test, and
# rustdoc accepts *any* compile error for it. The test passes when the snippet
# fails, for whatever reason - a typo, a missing import, the wrong error - so a
# fence that names no diagnostic is a test that cannot fail for the reason it
# exists, and one that names the wrong code is a false claim about what is
# guarded. F0.10 proved the extreme by construction: `compile_fail,E9999`
# passes on this toolchain, because rustdoc never reads past the comma. It
# counted 39 such fences and could repair only the one it owned. On this tree
# the checker reads 28 fences; the 13 that failed when it was written were
# repaired in the commit that wired this step, because a wired step that reds
# cannot land the commit that adds it.
#
# `scripts/gates/compile_fail.py` is the checker: the claim lives in the fence's
# info string and nowhere else (```compile_fail,Exxxx`), each snippet is
# compiled against this workspace and its own toolchain, and the claimed code
# must appear among the `error[Exxxx]` codes the snippet emits. A fence with no
# code, a malformed claim, a snippet that compiles and one that fails without a
# code are all violations, each named by `file:line`. Its `--self-test` runs
# beside it as its own step for the reason every other checker here has one: a
# checker nobody has watched red may be red on nothing. The missing toolchain,
# an unbuildable workspace and a rustc that disagrees with the rlibs (E0514) are
# this gate's cannot-run (2), never a violation of the tree.
run_step "compile_fail" fixed_test_env python3 scripts/gates/compile_fail.py --check
run_step "compile_fail controls" fixed_test_env python3 scripts/gates/compile_fail.py --self-test
# The design loop's two structural steps (U10d, `docs/design/loop.md`). A frame
# that drifts - a line wider than its pane, a number column off its edge, a row
# count that disagrees with the frame's height - reds the gate that lands it,
# rather than waiting for a reviewer to read 208 files. And a design literal
# that appears without a matching edit to `docs/design/inventory.txt` is a
# contract change somebody has to own, so the inventory reds until the baseline
# is updated in the same change. Both read the committed tree, so neither needs
# a built binary: `--score` reads the committed frames and `--inventory` reads
# the crate's sources.
run_step "design frames" fixed_test_env python3 scripts/design/frames.py --score crates/replen-tui/tests/snapshots
run_step "design drift" fixed_test_env python3 scripts/design/drift.py --inventory
# `U9`'s claim - every `replen` verb is reachable from the TUI - is a census, not a
# paragraph. `crates/replen-tui/tests/reachability.rs` parses the verb list from
# the CLI's own `--help` text and refuses a verb with no surface and no
# exemption; `scripts/gates/reachability.sh` is what runs it here, so the next
# verb the CLI gains fails the gate that lands it instead of a review three
# waves later. The script captures the help once and names it in
# `REPLEN_HELP_FILE`, so the gate and the test parse the same bytes, and it exits 2
# - this gate's cannot-run - when the CLI cannot be asked or prints no verb. An
# empty verb list is the failure the step exists to refuse: it would pass every
# verb without a surface being checked.
run_step "reachability" bash scripts/gates/reachability.sh
# The Python runtime is what a cell writes against: `bash()`'s handle, the
# namespace proxies, the protocol and wire types. `ty.toml` enables every rule
# at error, the generated stubs are typed at their generator rather than by
# hand, and the step runs with warnings fatal.
#
# The check reads the **declared** environment, not the host's `python3`:
# `ty.toml` names `.venv`, because `dill` is the runtime's serializer and the
# vault suite imports PyYAML. A fresh clone has no `.venv`, and the gate must
# not need an operator to create one: scripts/gates/ty.sh runs
# `uv sync --frozen --offline` first, then checks the interpreter and the two
# packages. A missing `uv`, or a cache that cannot supply the lock, is the
# gate's cannot-run (2), never a type error; ty's own 1 propagates.
#
# The step covers all three Python trees, and its name says so: `python/` is
# the runtime, `scripts/` is the board, the census and the gate's own checkers,
# which no type checker read before H8.49, and `fixtures/` is the code the gate
# runs, which no type checker read before H8.164. `ty.toml` names all three
# roots, so a sibling import in `scripts/coord` resolves instead of reporting
# `import-not-found` about an environment nobody described.
run_step "ty (python, scripts, fixtures)" bash scripts/gates/ty.sh
# And the other half of "Python ships only when ty and ruff are clean": the
# same declared environment now carries `ruff==0.17.6`, the version R2.30 and
# R2.31 measured the tree with. `scripts/gates/ruff.sh` runs the binary the
# lock names through `uv run --frozen`, checks its version against the pin (a
# different one is exit 2 naming both, because this host keeps a 0.15.14 shadow
# on PATH), then runs `ruff check` and `ruff format --check` over `python/` and
# over `scripts/`, and `ruff check` over `fixtures/`. A finding is the step's
# own 1; a cache that cannot supply the wheel is 2. The per-file ignores that
# let a script print its report, a test assert and a fixture be the corpus it
# is are in `pyproject.toml`, each with its reason; every other rule applies to
# them exactly as it does to the runtime. The formatter is not run over
# `fixtures/` because `fixtures/coverage/sources/python/cosmetic.py` exists to
# differ cosmetically from `mod.py`, and a rewrite would delete its subject.
run_step "ruff (python, scripts, fixtures)" bash scripts/gates/ruff.sh
# The two steps above prove the tree is clean; this one proves the steps reach
# it. A `run_step` whose command names nothing is green, and `ty.toml`'s root
# decides module resolution rather than which files are checked, so the guard is
# the command line in each script - and a guard nobody has watched fail may be
# guarding nothing. `fixtures_test.py` reads both scripts and the config, then
# plants one defect per case in a relocated copy of the real config: a removed
# entry reds naming the code it silenced, a planted `F401` reds naming the file,
# a planted undefined name reds `ty`, and a planted `print` - which the block
# names for that directory - stays green.
run_step "fixtures checked" fixed_test_env python3 scripts/gates/fixtures_test.py
# The test step runs with a fixed environment (`fixed_test_env` in lib.sh):
# `TMPDIR`, `PYTHONPATH`, `PYTHONHOME` and `PYTHONSTARTUP` removed, `TZ=UTC`,
# `LANG=C`, `LC_ALL=C`. A6.20d merged red because
# one test required `TMPDIR`, which the lane's shell set and the merger's did
# not, so this gate gave two answers for one tree. `REPLEN_TEST_TMPDIR` is kept:
# it is the fixture root the harness declares, not state to hide. The helper's
# comment says why the first is removed and the other three are fixed.
# The isolated namespace from the top of this file is the step's environment,
# not an assertion beside it. Loopback is brought up first - the tests write it
# - and every capability is dropped before `cargo` runs, so the suite is the
# same non-root, unprivileged process it is outside the gate, minus the route.
# The expansion is deliberately unquoted: `$network_isolation` is the command
# and its own flags, resolved once above.
# shellcheck disable=SC2086
run_step "test" fixed_test_env $network_isolation sh -c '
    ip link set lo up 2>/dev/null || true
    exec setpriv --bounding-set=-all --inh-caps=-all --ambient-caps=-all -- "$@"
' isolated cargo test --workspace --locked --quiet

# The targeted test step's own controls: the changed-crate read, the
# reverse-dependency closure (including a real broken dependent), the skipped
# report, the manifest fallback and `--workspace`. The merge gate runs
# `tests.sh` for its test step, so a selector that named nothing - or named
# every crate - must red here rather than narrow the landing silently.
run_step "tests controls" fixed_test_env python3 scripts/gates/tests_test.py
# The landing's own control: a two-crate workspace whose consumer test must red
# the scoped gate's test step (the F0.11 shape), the set and bound the digest
# prints, and the two cannot-run arms. It is a step rather than only an item's
# evidence because a gate script nothing runs is a document, and this one
# guards the gate that decides every landing.
run_step "scoped controls" fixed_test_env bash scripts/gates/scoped_test.sh
# And the preflight's controls, for the other half of the merge: both commands
# it runs, the skeleton a failure writes, and the ordering that refuses a red
# preflight before the gate starts. The preflight is part of the merge path, so
# a control that stopped running would leave the landing unguarded.
run_step "preflight controls" fixed_test_env python3 scripts/gates/preflight_test.py

# The gate's exit-code contract is a claim about this file, so this file runs
# the test that proves it. `scripts/gates/exit_codes_test.sh` builds a throwaway
# tree outside the checkout, copies the gate scripts into it, and asserts 0
# clean, 1 a violation and 2 a step that could not run against the copies. It
# never runs this file from this tree: the copy's own `exit codes` step is a stub
# in the fixture, so the gate does not call itself.
#
# It sits here, after `test` and before the named contracts below, because it is
# the last thing that can speak for every step before it. It was not a step for
# months, and a regression in `run_step`'s collapse of 2 into 1 stayed green
# until an item happened to list the script as evidence - which is how H8.27
# found it red on `ai/dev`. A contract nothing runs is not a contract.
run_step "exit codes" fixed_test_env bash scripts/gates/exit_codes_test.sh

# The retrieval gate is a step of its own rather than only a test in the suite
# above: SPEC.md section 12 lists "golden retrieval" among the things this gate
# proves, and a step that names it is a step a reader can point at. The suite
# proves the same assertions; this one is the named contract, and it keeps the
# numbers it passed at in `target/gates/golden_retrieval.log` for the reader who
# wants them. `scripts/gates/retrieval.sh` on its own prints them.
run_step "golden retrieval" bash scripts/gates/retrieval.sh
# And its controls, beside it: each guard is planted in a scratch tree and the
# gate must red naming the thing it planted, so a guard deleted from
# `retrieval.sh` is a red step rather than a silent loss of the check. The
# exit-code test stubs this script, so before this step the guards H8.2 added -
# the commit-pinned inputs and the skipped-control list - had no control at all.
run_step "retrieval controls" fixed_test_env python3 scripts/gates/retrieval_test.py
# The behavioural evals are a named contract for the same reason: the `test`
# step above runs the suite, but the item's evidence names `evals.sh`, and a
# gate script nothing runs is a document. The script prints the vector - one
# line per eval - so a red says which behaviour regressed, and it requires as
# many passing evals as the catalogue records, so a suite that shrank reddens
# here.
#
# This does run the suite twice, and that is deliberate. The `test` step
# runs `cargo test --workspace --quiet`: it reports a pass or a fail and prints
# no vector, and a test binary whose tests were renamed away still exits 0. The
# two claims that make this step worth its place are the ones that step cannot
# make - the vector is printed for the reader, and `evals.sh` refuses a run that
# printed no vector or fewer evals than `evals/catalogue.txt` records, which is
# the skip-is-not-a-pass rule applied to a suite. The marginal cost is three
# warm cargo invocations over an already-built tree; the first of them pays for
# the compile the step above already did.
run_step "evals" bash scripts/gates/evals.sh
# The LSP path needs a language server on the host to be useful live, and the
# offline gate has none. The fixture suite starts a real child process speaking
# real `Content-Length` framing, so the transport, selection, trust refusal and
# restart path are exercised without clangd or rust-analyzer installed.
run_step "lsp" fixed_test_env bash scripts/gates/lsp.sh

# `docs/security.md` states the claims this build can defend, and says of
# itself that a claim the code cannot support is a bug in the page. Nothing ran
# that page's tests: H8.6's own attack fixtures were declared in an item file and
# in no gate, so a control could be deleted with every step here still green.
# `scripts/gates/security.sh` runs the five families - prompt injection,
# secrets, addon escape, sandbox escape and public export leak - and
# `fixtures/security/run.py` refuses a declaration whose control is no longer in
# the source. It is a `run_step` rather than a test in the suite above for the
# reason `retrieval.sh` is: the claim is named, and a reader can point at it.
run_step "security" fixed_test_env bash scripts/gates/security.sh

# `doctor` checks this repository's own workspace, and it is the only gate step
# that does. Without it, an item can land a manifest that makes the tree's own
# configuration invalid - K3.1 nearly did - and every unit test stays green
# because no test reads the real workspace directory. The exit code is the
# contract: 0 when
# nothing is actionable, 1 when something is. A warning is not a failure, so an
# unbuilt backend does not block a merge.
run_step "doctor" bash scripts/gates/doctor.sh
run_step "records" fixed_test_env bash scripts/gates/records.sh
# And the controls for the set check, beside it. A refusal nobody has watched
# fire may be refusing nothing: `records_test.py` builds a records tree with two
# files on one number, a tree with a hole in the sequence, and a tree whose
# `docs/` and module docs cite an `ADR` that has no file, and requires each to
# be red - plus a clean tree at 0 and the four inability cases at 2. The case
# the duplicate `0015` was is the first control it builds.
run_step "records controls" fixed_test_env python3 scripts/gates/records_test.py

# `docs/migration/` is a committed snapshot of what each absorbed repository
# offered and where every behaviour went, and SPEC.md section 8 makes it the
# evidence the archive stands on. H8.7 wrote the gate that validates it and
# nothing ran it: the scoped gate keyed it on `benches/`, and this file - the
# gate `AGENTS.md` names for the release - did not mention it at all. A record
# that drifts from the tree, or a tool that loses its home, went unnoticed, which
# is the shape the coverage matrix had before A6.24.
#
# `all` because `parity.sh` refuses a bare invocation with 2 by its own contract,
# and `run_step` carries that 2 as this gate's CANNOT RUN: the step would fail on
# its argument count rather than on the tree. The wrapper expands `all` into one
# run per record and keeps the worst answer, so one red record reddens the step
# and one unreadable record makes it a cannot-run.
run_step "parity" fixed_test_env bash scripts/gates/parity.sh all
# And its controls, beside it, for the reason every other checker here has its
# own: `parity_test.py` plants a false kept claim and a false dropped claim in a
# scratch tree and requires each to red, then removes the check and requires the
# same fixture green. A parity step nobody has watched refuse may be refusing
# nothing. It is a stub in `exit_codes_test.sh`'s fixture - that file proves the
# step is wired, this one proves the checker can fail - so the two together are
# the census and the control.
run_step "parity controls" fixed_test_env python3 scripts/gates/parity_test.py

# The v0.1 release corpus and its mock-provider self-test. The corpus is fixed
# and committed under `scripts/gates/v0.1/`, so two runs are comparable, and the
# self-test runs it twice and requires the two runs to agree. It needs no API
# key and no network: the mock provider plays a recorded script, and the refusal
# task is refused before a socket exists. It is the reviewer's proof and this
# gate's step; the live run against a real provider is V0.1e's and spends money,
# so it is not a gate step. The corpus check `run.py --check` runs inside
# `v0.1.sh --self-test` first, so a malformed corpus reds here before a model is
# called; `v0.1_test.py` is the mutation-style control and is an evidence
# command of its own, not a step of this gate.
run_step "v0.1 self-test" fixed_test_env bash scripts/gates/v0.1.sh --self-test

# The retirement gate (SPEC.md section 8, item V0.1a1): the three absorbed MCP
# servers - `knowledge-mcp`, `lsp-mcp`, `research-mcp` - are absent from the
# directory they lived in, each migration record under `docs/migration/` carries
# a `retired:` reference naming its archive, and no crate, script or
# configuration in this tree reads an external MCP path.
#
# **It is expected to red until V0.1a2 does the deletion.** That is the item's
# contract, not a defect in the step: the check is written *before* the deletion
# so the deletion has something to red against, and a check that was green
# before anything was retired would be proving nothing. V0.1a2 writes the archive
# references and removes the three directories, and this step then goes green
# without being edited.
#
# It sits **last** for that reason. The gate stops at its first red step, so a
# check that is expected to red placed anywhere else would hide every step after
# it - and those steps are the ones that prove the rest of the tree while the
# retirement is in progress. Last, the red is attributable to exactly this one
# question and the digest above it is the full account of everything else.
#
# A red here is therefore the gate's 1 and its `file:line` defect, exactly as
# any other step's violation; there is no softening arm, no warn-and-continue
# and no opt-in to skip it. The step is wrapped in `fixed_test_env` like every
# other interpreter invocation in this file.
run_step "mcp retired" fixed_test_env python3 scripts/gates/mcp_retired.py --check
# And its controls, beside every other checker's: a recreated checkout, a record
# with no `retired:` line, a code path into a retired checkout and a
# configuration that binds one each red with their own `file:line`, and a name
# that is a fixture directory or a comment stays green. A guard nobody has
# watched refuse may be refusing nothing, and this one is the proof the
# retirement is real rather than narrated.
run_step "mcp retired controls" fixed_test_env python3 scripts/gates/mcp_retired.py --self-test

printf '\nOK  offline gate clean   (logs: target/gates/)\n'
