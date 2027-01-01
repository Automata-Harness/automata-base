#!/bin/sh
# The workflow documents, as a gate step.
#
# `scripts/coord/workflow_test.py` checks the documents this repository ships,
# and it also runs its own refusal cases on an inline probe. That is why it
# tolerates an absent workspace `workflows/`: a lane that has not received the
# documents yet may legitimately have none. The gate is not a lane. A merged
# tree without `board.toml` or `audit.toml` is the regression this step exists
# to catch, and the checker's note-and-exit-0 would let the gate go green with
# the documents deleted. So the wrapper names the shipped documents the gate
# requires and refuses before the checker can call their absence a legitimate
# state.
#
# The list below is a claim, not an example: adding a shipped workflow document
# means adding its name here, or the gate does not promise the new document.
# Other files are the checker's business; this wrapper does not require the
# directory to contain only these two — it **refuses** a document the list does
# not name, so the list and the directory cannot drift apart silently.
#
# Exit codes follow the gate contract:
#   0  the checker passed
#   1  the checker found a violation, or a shipped document is not named above
#   2  the checker could not run: python3 or a required document is missing

set -eu

CDPATH=
ROOT=$(CDPATH='' cd -- "$(dirname -- "$0")/../.." && pwd)
cd "$ROOT"

command -v python3 >/dev/null 2>&1 || {
    printf 'CANNOT RUN  python3 is not installed\n' >&2
    exit 2
}

# The workspace name is resolved by `workspace.py`, the one implementation of
# it; a hardcoded name here would be a second rule for the same directory.
workspace=$(python3 scripts/coord/workspace.py) || exit 2

# The one list of documents this step promises. Everything below reads it, so a
# document added to the tree and a document added here cannot disagree.
required="board.toml audit.toml"

for name in $required; do
    document="$workspace/workflows/$name"
    if [ ! -f "$document" ]; then
        printf 'CANNOT RUN  %s is missing: the gate requires the shipped workflow documents\n' "$document" >&2
        exit 2
    fi
done

# The list and the directory must agree in **both** directions. A document added
# without naming it above would be checked by the checker and required by
# nothing, so deleting it later would leave the gate green — the same regression
# this step exists to catch, one document over. A present document the list does
# not name is therefore a violation of this step's own contract, not a missing
# tool: exit 1, with the name the list is missing.
for document in "$workspace"/workflows/*.toml; do
    [ -e "$document" ] || continue
    # `${x##*/}` rather than `basename`: the gate runs this step with a scrubbed
    # PATH, and an external command here is a dependency the step does not have.
    name=${document##*/}
    case " $required " in
    *" $name "*) ;;
    *)
        printf 'the workflow document %s is not named by the gate step: add it to `required` in scripts/gates/workflow.sh\n' "$name" >&2
        exit 1
        ;;
    esac
done

exec python3 scripts/coord/workflow_test.py
