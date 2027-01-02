#!/bin/sh
# SPDX-License-Identifier: MIT OR Apache-2.0
# Release-candidate benchmark smoke: reference report + recomputed aggregate.
set -eu
CDPATH=
ROOT=$(CDPATH='' cd -- "$(dirname -- "$0")/../.." && pwd)
cd "$ROOT"
mkdir -p target
bash scripts/bench/run.sh --report >target/bench-smoke.txt
python3 scripts/bench/spot_check.py target/bench-smoke.txt >target/bench-smoke.json
cargo test --locked -p replen-bench >/dev/null
echo "bench-smoke: ok"
