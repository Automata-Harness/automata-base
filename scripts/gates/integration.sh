#!/bin/sh
# The integration gate: network allowed, model mocked (SPEC.md section 12).
#
# This gate proves adapters: cassettes for provider traffic, local MCP and LSP
# servers, provider mocks. It may open a socket; it may not call a model.
#
# It runs the offline gate first. A later gate over a red earlier gate is
# measuring a tree that is already known to be broken, so a red offline gate
# ends this one with the same code.
#
# PLACEHOLDER, and a tested one. There is no integration suite to run yet: the
# harness that will replay cassettes is `crates/replen-testkit` (F0.7), and F0.7
# and P1.1 own the suites this gate will run - cassettes, local MCP and LSP
# servers, provider mocks. Until then this gate does three honest things and no
# more:
#   * it checks that the cassette harness exists and is wired (the census
#     declares it, the manifest is the crate the census names),
#   * it prints `no integration suite wired (owner: F0.7/P1.1)`, and
#     `scripts/gates/exit_codes_test.sh` asserts that line, and
#   * it reds the moment an integration suite appears that it does not run.
# It does not print `ok` next to a step named like a suite that does not exist,
# and it does not exit 0 while pretending a suite ran.
#
# Exit codes
#   0  clean
#   1  a violation
#   2  the gate could not run (a required tool is missing)

set -eu

CDPATH=
# shellcheck source=scripts/gates/lib.sh
. "$(dirname -- "$0")/lib.sh"
cd "$ROOT"

# The same floor `offline.sh` states, checked before this gate's own steps. The
# chained offline gate checks it again; a standalone integration run must give
# the same answer rather than reach a step with an interpreter the tree refuses.
# The floor owns the missing-interpreter answer too, so no `require python3`
# stands in front of it.
require_python_314
require cargo
require rustfmt
require cargo-clippy

# ---------------------------------------------------------------- the gate

run_step "offline gate" sh "$ROOT/scripts/gates/offline.sh"

# The cassette harness is a crate, and the census is what owns the crate set:
# `scripts/scaffold.py --check` in the offline gate above already proved the
# tree matches it. Here we prove the crate this gate depends on is the one the
# census names, so a rename cannot leave the gate pointing at nothing.
#
# When the cassette suite lands here (F0.7), run it through `fixed_test_env` as
# the offline gate's test step does: a test's verdict must not depend on the
# environment the gate inherited. There is nothing to normalise yet - the
# offline gate this one chains already normalises its own test step - and this
# note is where the author of that suite is told the rule, beside the step that
# will hold it.
step "testkit wired"
(
    set -eu
    manifest=crates/replen-testkit/Cargo.toml
    [ -f "$manifest" ] || {
        echo "no $manifest: the cassette harness crate is missing"
        exit 1
    }
    grep -q '^name = "replen-testkit"$' "$manifest" || {
        echo "$manifest does not name the package replen-testkit"
        exit 1
    }
    python3 scripts/scaffold.py --list | grep -q '^replen-testkit[[:space:]]' || {
        echo "the census does not declare replen-testkit"
        exit 1
    }
) >"$step_log" 2>&1 && pass || fail

# The placeholder is a declared contract, not a silent skip. It prints one line
# with the owner of the absent suite - `no integration suite wired (owner:
# F0.7/P1.1)` - and `scripts/gates/exit_codes_test.sh` asserts that line, so a
# gate that stops saying it reds the contract test. The same step reds the
# moment an integration suite appears and this gate does not run it, so the
# placeholder cannot outlive its reason by being forgotten.
#
# What counts as an integration suite: a test target whose name begins
# `integration`, or a `tests/integration/` directory. It is deliberately not
# "any tests/ tree": every crate ships unit-level integration tests under
# `tests/`, the offline gate's `cargo test --workspace` already runs them, and a
# guard that redded on all of them would be red on the tree this gate ships in.
# The suites F0.7/P1.1 wire - cassettes, local MCP and LSP servers, provider
# mocks - land under one of the two names above.
step "no suite wired"
(
    set -eu
    found=
    for candidate in crates/*/tests/integration*.rs crates/*/tests/integration; do
        if [ -e "$candidate" ]; then
            found="$found $candidate"
        fi
    done
    if [ -n "$found" ]; then
        echo "an integration suite exists but this gate does not run it:"
        printf '%s\n' "$found"
        echo "wire it into scripts/gates/integration.sh instead of keeping"
        echo "the placeholder"
        exit 1
    fi
    echo "no integration suite wired (owner: F0.7/P1.1)"
    echo "The cassette harness, the local MCP and LSP servers and the provider"
    echo "mocks are F0.7/P1.1's suites. This step states the gap instead of"
    echo "printing ok beside a suite that does not exist, and it reds the"
    echo "moment an integration suite appears above."
) >"$step_log" 2>&1 && pass || fail
# The placeholder is in the *digest*, not only in the step log, because the
# digest is what a reader sees and what the contract test reads. It is printed
# after the step passes: a tree that carries an integration suite fails above and
# never claims the placeholder.
printf '      no integration suite wired (owner: F0.7/P1.1)\n'

printf '\nOK  integration gate clean   (no integration suite wired; owner: F0.7/P1.1; logs: target/gates/)\n'
