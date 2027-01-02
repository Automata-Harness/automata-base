#!/bin/sh
# The language-server step: the crate against a fixture server, not a real one.
#
# `cargo test --workspace` already runs this suite, but a named gate step is a
# claim a reader can point at: the LSP path is exercised on every offline run,
# and the fixture server is the proof that it does not need clangd or
# rust-analyzer installed to do it. The fixture is written under `/tmp/opencode`
# by the test itself; the checkout carries no server script.
#
# Exit codes follow the gate contract: 0 clean, 1 a violation, 2 the step could
# not run (a missing `cargo`).

set -eu

CDPATH=
# shellcheck source=scripts/gates/lib.sh
. "$(dirname -- "$0")/lib.sh"
cd "$ROOT"

require cargo

# One test target, not the whole crate: the fixture suite is the claim this step
# exists for, and the workspace test step runs the unit tests beside it.
cargo test -p replen-lsp --test fixture --locked --quiet
