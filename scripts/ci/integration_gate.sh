#!/usr/bin/env bash
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$ROOT"
command -v python3 >/dev/null || {
    echo "integration: python3 missing" >&2
    exit 2
}
python3 scripts/ci/check_language_boundaries.py
python3 scripts/ci/check_language_boundaries_test.py
python3 scripts/ci/check_contracts.py
python3 scripts/ci/check_contracts_test.py
python3 scripts/ci/check_docs_links.py
python3 scripts/ci/check_docs_links_test.py
python3 scripts/ci/check_docs_examples.py
python3 scripts/ci/check_docs_examples_test.py
python3 scripts/integrations/test_replen_ci.py
python3 scripts/ops/org_audit.py --self-test
for test in scripts/ops/bump_component_pins_test.py scripts/ops/rulesets_test.py scripts/ops/source_is_release_test.py scripts/ops/visibility_policy_test.py; do
    python3 "$test"
done
prefix="$(mktemp -d /tmp/opencode/replen-dry-XXXXXX)"
trap 'rm -rf "$prefix"' EXIT
./install.sh --dry-run --prefix "$prefix" >/dev/null
