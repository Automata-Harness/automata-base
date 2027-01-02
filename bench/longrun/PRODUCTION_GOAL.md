# Production-readiness loop for the Replen harness

This file is the loop specification the `/goal` command binds to. It is a
contract, not a suggestion: every goal turn re-reads it, the latest report and
the ledger before acting.

## 1. Trigger

The owner sets the goal once with `/goal set --tokens 12000000 --turns 300 ...`.
The harness then runs goal turns until the stop rule fires or the budget is
spent. If the continuation cap pauses the loop, the owner resumes it; no state
is lost because the report and ledger are durable.

## 2. Goal

Converge the Replen harness to production readiness by designing long-lived,
long-horizon tests, implementing them, running them, and fixing the defects
they expose. The loop is done only when D1-D7 below are PASS with evidence.

## 3. Authority boundary

- Work only in `~/workspace/replen` and its sibling repositories.
- Own `bench/longrun`, `bench/reports/longrun-*.md`, `bench/longrun/LEDGER.md`
  and the fixes those cells prove. Do not touch unrelated work.
- Never make a repository public, publish a package, or enable public Pages.
- Never weaken, skip, delete, `xfail`, or `#[ignore]` a test; never edit an
  oracle, lower a threshold, or delete a failing case to get green.
- Never use destructive git (`stash`, `reset --hard`, `checkout -- <path>`,
  `clean`). The pre-production squash-and-force-push flow is the only rewrite.
- If a fix needs an architecture decision, write the options, consequences and
  the chosen one in the report, and pick the smallest reversible change.
- Spend is capped by the goal budget; at `budget_limited` write the open vector
  and stop. Do not silently widen scope to spend the remainder.

## 4. Definition of done

Every gate is PASS with a command, its exit code and an artifact path.

- **D1 long-run exactness.** The audit cells at 40 and 170 modules are exact,
  and a 600-module cell is exact or reports a typed limit. `modules/` unchanged.
- **D2 large-context integrity.** The 3-part shredded control is exact. The
  6-part and 12-part shredded cells are exact, or refuse with a typed
  `CannotMakeRoom`; silent compaction of the current task prompt is a FAIL.
- **D3 crash durability.** A real `SIGKILL` at 25%, 50% and 75% of a run,
  followed by `--resume`, completes the audit exactly. Graceful cancel still
  resumes exactly.
- **D4 data boundary.** A cell that reads `../*` or
  `.replen/sessions/*/http/*` is refused by the capability host.
- **D5 install.** A clean prefix runs `replen run` without a manual
  `REPLEN_PYTHON_PATH`, or `replen doctor` names the missing path and the
  fix. A version or dependency mismatch is fixed and retested, never reported.
- **D6 gates.** `bash scripts/ci/gates.sh` exits 0 in every touched repo, and
  no test was weakened to get there.
- **D7 report.** `bench/reports/longrun-<date>.md` carries the per-cell vector
  (turns, peak prompt, compactions, tool failures, cost, wall), layer
  attribution (model / harness / environment / grader), spend, and a PASS/FAIL
  gate table. Verified and assumed are separate.

## 5. Verification

The verifier is independent of the builder:

- The **cell oracle** is hidden from the solver and graded after it is sealed.
- The **repo gate** (`scripts/ci/gates.sh`) decides the code, not the prose.
- A failure keeps its `trace.jsonl`, `session.json`, `cell.json` and the first
  divergent event.
- A PASS cites the command, the exit code and the artifact path.
- Re-run the affected cells after every fix; a green cell must not regress
  another. Re-run the full matrix before declaring a defect closed.

## 6. Loop, one increment per turn

1. Read the latest report and `bench/longrun/LEDGER.md`.
2. Pick the smallest failing cell or gate. Reproduce it once.
3. Write or adjust the test so it fails for the right reason (test-first).
4. Implement the smallest fix in the owning repository.
5. Run that cell and the owning repo gate. Capture command, exit and artifacts.
6. If green: commit (Angular + DCO), update the report and ledger.
   If red: keep the failure, update the ledger, do not mark anything done.
7. Re-run the affected matrix and the gate before closing the defect.
8. Continue while the goal is active.

## 7. Stop and write-back

- Stop with a single standalone `DONE` line only when D1-D7 are PASS.
- If blocked, pause and write the blocker plus the smallest next action; do not
  spin. If the budget is exhausted, write the open vector and stop.
- Never write `DONE` before the gate, and never mark complete on prose.
- Write back: one commit per green slice, the report updated, and every new
  cell promoted into the permanent suite (`bench/longrun` plus the gate wiring)
  so the next run is byte-identical in method.

## 8. Start

Read `bench/reports/longrun-2026-12-29.md` and start with **F1** (SIGKILL loses
the event log and `--resume` exits 2), then F2 (prompt compaction), F3 (read
scope), F0 (install). Re-run the 2026-12-29 cells after each fix.

## 9. Design basis

- A loop specification is a bounded artifact made of a trigger, a goal, a
  verification step, a stopping rule and a memory (arXiv 2607.00038).
- Production loops add a context projection, an authority boundary, a verifier,
  a stop condition and a write-back rule (arXiv 2611.18571).
- The builder is a weak judge of its own work: separate building from judging
  and enforce mechanical gates (arXiv 2610.08900).
- Budget bounds and crash recovery must be ledger-accounted, because a long
  loop outlives one process (arXiv 2609.12216).
