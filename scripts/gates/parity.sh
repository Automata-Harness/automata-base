#!/bin/sh
# The migration parity gate: `parity.sh <area>`, or `parity.sh all`.
#
# The wrapper exists for three reasons and does nothing else. It refuses a
# missing or surplus argument here, before the interpreter is asked, so a usage
# mistake is this gate's cannot-run (2) rather than an `IndexError` traceback.
# It anchors the working directory at the checkout that holds this script - the
# same rule `scripts/gates/lib.sh` follows - because the checker reads
# `docs/migration/`, the board and `cargo` relative to the root, and a caller
# who ran it from a subdirectory would otherwise be told there is no record.
# And it expands `all` into one run per record, so the gate has one entry point
# that covers every area without a caller having to know the list.
#
# The work is `scripts/gates/parity.py`: exit 0 when the record's claims hold,
# 1 when one does not, 2 when the question cannot be asked. The checker owns all
# three codes; this file adds none. `all` is the checker run once per record and
# the worst answer kept: 2 when any area could not be asked (a later area's
# green is meaningless over a record the gate cannot read), 1 when any claim
# failed, 0 when every record holds. An `all` over no record is cannot-run (2)
# rather than a green over nothing.
#
# A record is a bare file name under `docs/migration/`, so `all` takes every
# `*.md` there. `README.md` is the one exception: it is the directory's index,
# not an area, and a record's area is its file name without `.md`.
#
# H8.7 added `all` and the two records beside `knowledge.md`. Wiring the gate
# into `offline.sh` is a change to that file, which H8.7's scope does not cover.

set -eu
CDPATH=

here=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
root=$(CDPATH='' cd -- "$here/../.." && pwd)

if [ "$#" -ne 1 ]; then
    printf 'usage: parity.sh <area>|all   (a record under docs/migration/)\n' >&2
    exit 2
fi

command -v python3 >/dev/null 2>&1 || {
    printf 'parity: cannot run: python3 is not installed\n' >&2
    exit 2
}

cd "$root"

if [ "$1" != all ]; then
    exec python3 "$here/parity.py" "$1"
fi

records=0
green=0
red=0
unrunnable=0
status=0

for path in docs/migration/*.md; do
    # The glob stands for itself when the directory holds no record at all.
    [ -f "$path" ] || continue
    name=${path##*/}
    if [ "$name" = README.md ]; then
        continue
    fi
    area=${name%.md}
    records=$((records + 1))
    code=0
    python3 "$here/parity.py" "$area" || code=$?
    if [ "$code" -eq 0 ]; then
        green=$((green + 1))
    elif [ "$code" -eq 1 ]; then
        red=$((red + 1))
        if [ "$status" -eq 0 ]; then
            status=1
        fi
    else
        unrunnable=$((unrunnable + 1))
        status=2
    fi
done

if [ "$records" -eq 0 ]; then
    printf 'parity: cannot run: no record under docs/migration/\n' >&2
    exit 2
fi

printf 'parity: %d area(s): %d green, %d red, %d could not run\n' \
    "$records" "$green" "$red" "$unrunnable"
exit "$status"
