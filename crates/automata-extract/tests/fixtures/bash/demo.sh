#!/usr/bin/env bash
# Fixture: a small shell script for the extractor's golden outline.

set -eu

# shellcheck disable=SC1091 # fixture intentionally names an absent sibling source
source ./lib.sh

# shellcheck disable=SC2034 # fixture value exists to exercise extraction
LIMIT=10

# Adds two numbers.
add() {
    echo $(($1 + $2))
}

# Runs the fixture.
main() {
    local total
    total=$(add 1 2)
    echo "$total"
}

main "$@"
