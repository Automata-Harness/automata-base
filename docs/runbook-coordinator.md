# Coordinator runbook

What the coordinator does, in order, and what it does when something is wrong.
The agent file `.opencode/agent/coordinator.md` is the short version; this is the
detail, and it is a document because a coordinator that has to rediscover a
procedure will improvise one.

## The invariant

Only `scripts/coord/dispatch.py` changes a work item. Only `merge` closes an item
as `done`. Only a reviewer's verdict lets a merge proceed. If any of those is
bypassed by hand, the board is lying, and every later wave is built on the lie.

## Every turn

```sh
bash scripts/coord/wave.sh
```

That prints in-progress, in-review with verdict and sha, ready, waiting grouped
by reason, closed by outcome, and drift. It is read-only.

Then, in this order:

1. **Drift.** If `wave.sh` reports drift, fix it before anything else. Drift is
   a worktree with no item, an item in-progress with no worktree, a closed item
   whose worktree survives, or a graph violation. A drifting board means a
   previous turn left state behind, and dispatching over it compounds the
   mistake.
2. **Reviews.** Every item in `in-review` with no verdict gets a reviewer. A
   reviewer never writes, so several can run at once.
3. **Merges.** Every item in `in-review` with `verdict: pass` whose dependencies
   are closed as `done` gets merged, in dependency order, one at a time.
4. **Dispatch.** `dispatch.py plan --json` gives the next wave. Start each item
   and dispatch an implementer with the item file as the whole brief.
5. **Report.** One short block to the owner: merged, in flight, blocked and why,
   waves remaining.

## The forced-file table

A `scope` that does not name the files its own Work forces is a record defect,
and it is the one this board paid for most often: the same finding landed six
times in one wave - seven records, because one finding named two - and every one
was a record defect rather than a code defect, the work correct and the record
short. Every one of those paths was discoverable before dispatch. The rows are
the table of record in `scripts/coord/fields.md`; they are repeated here because
this is the document a coordinator reads before it widens a record by hand.

| Trigger                                                  | Paths it drags                                                 | Refusal                               | Why                                                                                                        |
| -------------------------------------------------------- | -------------------------------------------------------------- | ------------------------------------- | ---------------------------------------------------------------------------------------------------------- |
| a new crate, or a new dependency in a generated manifest | `scripts/scaffold.py`, `Cargo.lock`                            | `BOARD_SCOPE_MISSING_CENSUS_MANIFEST` | the census renders every manifest byte for byte, and the lock follows the dependency the manifest declares |
| a new gate step                                          | `scripts/gates/offline.sh`, `scripts/gates/exit_codes_test.sh` | `BOARD_SCOPE_MISSING_GATE_STEP`       | the exit-codes fixture carries one stand-in per step, and its clean control reds without the new one       |
| a new gate script                                        | `scripts/gates/<x>.sh`                                         | `BOARD_SCOPE_MISSING_GATE_SCRIPT`     | the item's own evidence runs it, so the scope must already carry the file the evidence names               |
| a display or wire kind                                   | -                                                              | -                                     | every file that renders it, or the item says which one it is not changing and why                          |
| a shared append point                                    | -                                                              | -                                     | say so in `exclusive`, so two lanes do not collide on it                                                   |

`dispatch.py validate` enforces the three rows that have a code, from the
item's own fields: a claim on a manifest is a dependency in a file the census
renders, so row one fires for an existing crate as well as a new one; a path the
evidence names that the tree does not have is a file the item creates, so `scope`
must carry it, and a gate script drags the gate and its fixture with it. Row two
can only fire that way: a step added to a gate script the tree already has is an
edit, not a creation, and the board cannot see it. Two refusals have no row of
their own: `BOARD_SCOPE_MISSING_FORCED_PATH` for any other path the evidence
names that the tree does not have, and `BOARD_MANIFESTS_NONE_BUT_A_CRATE` for
`manifests: none` on a record whose scope names a crate the tree does not have. A
record that names the path and the item that owns it passes - excluding a forced
path is a defect only while the record still claims the work - and the named item
has to be on the board with the path in its own claim. Rows four and five are
judgement and stay judgement: a check that guessed which files render a new kind
would refuse legitimate records.

What the check cannot do is worth as much as what it does. It reads `evidence`
and it reads a path the tree does not have, so it refuses the classes where the
item _creates_ a file - a new gate script, a new crate, a new dependency in a
generated manifest - and it cannot refuse a class where the item _edits_ one that
already exists: a step added to `scripts/gates/offline.sh` (H8.57c, H8.119), a
module added to a crate, a forced path the record never puts in `evidence`
(X7.7b). Those stay the table's job and the reviewer's finding, which is why the
rows are here and not only in the code.

Widening a record stays the coordinator's act, never a lane's. A lane that finds
its scope short reports a deviation; the coordinator either widens the record or
files the rest as its own item, and the second is the better answer when the
work is two behaviours.

## Dispatching

```
python3 scripts/coord/dispatch.py start <ID>
```

`start` refuses when the item is not `open`, when a dependency is not closed as
`done`, when a dependency was cancelled or superseded, or when the worktree
already exists. Do not work around a refusal: it is the board telling you the
plan is wrong.

The implementer's brief is the item file, verbatim, plus the worktree path, the
branch and the evidence commands. Never paraphrase an item. If it is ambiguous,
that is a plan defect: report it and hold the item.

## Reviewing

A reviewer gets the item file and a frozen sha. It reruns the evidence itself
and walks the review checklist. Record the verdict:

```
python3 scripts/coord/dispatch.py review <ID> --verdict pass
python3 scripts/coord/dispatch.py review <ID> --verdict fail --findings "<one line>"
```

A `fail` returns the item to `in-progress` with the finding, and the finding is
in the next implementer's brief. A second `pass` on the same commit is refused:
a re-review needs a new commit, because otherwise the same tree is reviewed
twice and the second verdict means nothing.

The artifact a lane writes under `target/evidence/<ID>/` is a capture for that
lane: it is gitignored and it goes with the worktree. It is not what the
reviewer reads. The reviewer reruns the command on the frozen tree and again on
the merged tree, and that rerun is the durable proof (ADR-0017).

## When an item is too large

A reviewer that finds an item needs two behaviours, or two crates' paths that
cannot be reviewed together, has found an oversized item, not a failed
implementation. The plan agent amends the graph: it replaces the item with an
epic and its children, so the next wave dispatches the slices instead of
re-dispatching the whole.

The two `parent` values are not the same value, and neither is written in the
other's place. In the plan's report a child's `parent` is the epic step's
**title** - a step has no other identity before the board exists. The recorded
item's `parent` is the **item id** the record step (`scripts/coord/dispatch.py`,
H8.57) assigns and resolves the title to, and the board refuses an item whose
`parent` is not on it (`items.get(item.parent)`). So the plan names a title and
the record step writes an id: never write a title into an item file's `parent`.
The shape is A6.41's; the amend mechanism is not.

## Merging

```
python3 scripts/coord/dispatch.py merge <ID>
```

Refuses when the item is not `in-review`, when the verdict is not `pass`, when a
dependency is not `done`, or when the coordinator worktree is missing. On a red
gate it aborts the merge and leaves the item `in-review` with its passing
verdict, so the fix is a new report rather than a new review cycle.

A lane may change `.automata/todo/SPEC.md` when the item's scope names it: the design
of record is a document an item can deliver, and the reviewer reads its diff in
the item like any other document. An item row is never a lane's to change,
whatever the scope says, and `merge` refuses every other `.automata/todo` path by
name.

After a green merge it removes the worktree and deletes the branch from the
coordinator worktree, where the branch is an ancestor. A failure to delete is a
typed refusal, not silence: a surviving lane branch is how the next `start`
collides with itself.

## Python 3.14

Every command in this runbook that runs Python - the board, the gates, the
checks - runs under Python 3.14, which the tree requires: `pyproject.toml`
declares `requires-python = ">=3.14"`, and the formatter pass R2.30b lands uses
PEP 758 syntax that 3.13 cannot parse. The offline gate states the floor before
its first step: a `python3` below 3.14 is exit 2 naming both versions, not a red
tree. On a host that answers, the gate prints the interpreter it resolved and
pins that binary for every step and every test that spawns `python3` by name.

A coordinator who sees exit 2 from the floor should fix PATH or the host. It is
not a gate failure and not a reason to report the item blocked: the item's tree
has not been judged.

## When the gate goes red after a merge

The merge already landed. Do not revert by default, and never rewrite history.
Report the item back with the gate output:

```
python3 scripts/coord/dispatch.py report <ID> --blocked "<gate output>"
```

That returns it to `open` with `blocked_by` set. Dispatch a fix, or amend the
plan if the defect is in the plan rather than the code.

## When the board and the branch disagree

If an item sits `in-review` while its reviewed commit is already on `automata/dev`, the
board is wrong, not the work. `reconcile` repairs it by proving what happened
rather than by asserting it:

```
python3 scripts/coord/dispatch.py reconcile <ID>
```

It requires the reviewed commit to be an ancestor of `automata/dev`, finds the merge
commit that has it as a parent, runs the gate on the integrated tree, and only
then closes the item. If any of those fail it writes nothing. It is the repair
for an item `merge` will not take - one that is not in review - and it exists
because a merge can land without the board hearing about it, which is exactly
what a failed abort used to do. An item in review goes through `merge` itself:
that command closes a reviewed commit already on `automata/dev` (see "Board-only
work").

## Board-only work

An item whose whole deliverable is `.automata/todo` - H8.64a is the case - is
coordinator work and takes no implementer lane: `merge` refuses a lane that
changes an item row, and `close --outcome done` refuses a kind that takes a
lane. The coordinator lands the reviewed commit on `automata/dev` itself, directly or
by fast-forwarding the lane branch, and the reviewer reads that commit. Then:

```
python3 scripts/coord/dispatch.py merge <ID>
```

`merge` proves the commit is an ancestor of `automata/dev`, records the landing - the
merge commit that carried it, or the commit itself when it landed by
fast-forward - gates the integrated tree, closes the row as done, and retires
the lane. An in-review item whose commit is already on `automata/dev` therefore
closes with `merge`, not with a hand edit and not with `close`.

## When an item is cancelled or superseded

```
python3 scripts/coord/dispatch.py close <ID> --outcome cancelled --reason "..."
```

Its dependents become blocked with "closed as cancelled; the plan must be
amended". That is correct: work whose premise was withdrawn must not silently
unblock. The Plan agent amends the graph, which means editing the dependent
items' `deps` to name whatever replaced the cancelled one.

`--outcome done` is refused. Work becomes done by merging.

## Parallelism

`plan` returns the lane count from real headroom: cores minus current load,
capped by `--max-subagents` (default 4). Do not raise it because the queue is
long. A queue that waits costs nothing; a machine that thrashes costs every lane.

Two items never share a wave when their scope globs overlap, when they claim the
same exclusive key, or when the graph says their impact sets intersect. The
board reports the conflict; do not reorder the files to get around it.

## Branches

`automata/dev` is the integration branch and the coordinator writes only there.
`main` is the release line: the owner fast-forwards it to `automata/dev` at the
release gate, and nothing else touches it.

The first eight commits went to `main` directly, before `automata/dev` existed
(bootstrap) and out of habit afterwards. That is recorded rather than rewritten:
rewriting history to hide it would cost more than the inconsistency does. From
the first commit after this note, every coordinator commit lands on `automata/dev`,
and `main` is advanced only by the owner.

A consequence worth knowing: once an item has landed, `automata/dev` carries a merge
commit and is no longer a fast-forward of `main`. Bringing `main` in therefore
needs `git merge --no-ff -m "<conventional message>" main`, because the
commit-msg hook refuses git's generated "Merge branch 'main'" subject. The
coordinator does this itself, with a message, rather than bypassing the hook.

## The bootstrap exception

The item that creates the repository cannot run in a worktree, because the
branch it would branch from does not exist yet. `bootstrap` closes exactly that
item and refuses once `automata/dev` exists. It is not a general escape hatch, and a
second use is a defect.

## Reporting to the owner

One block per wave. No narrative, no restating the plan, no congratulation. The
owner reads the board; the coordinator's job is to say what changed and what is
stuck.

```
merged:   F0.1 (bootstrap), d92dee4, c4e8706
flight:   F0.2, F0.3, F0.4
blocked:  94, mostly on F0.4 and R2.4
waves:    25 remaining at 4 lanes
```
