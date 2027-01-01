# Long-run ledger

Durable memory for the production-readiness goal. Update every turn: a crash
or a budget pause must lose no state.

- Last known-good commits, all pushed and squashed into each repo's root
  `chore: init v0.1`: `replen-base` `20c3ce0`, `replen-daemon` `58b7b6c`,
  `replen-tool-todo` `7329b49`, umbrella root (pins). Every repo's
  gate exits 0 at these commits, and the daemon pins base `20c3ce0`, so F2's
  flag is wired into `replen run`. Earlier hashes in this ledger are the
  pre-squash development record.
- Spend to date: about $0.16 of the $10 cap (the re-measured matrix cost
  about $0.057 in priced cells).
- Current gate: D1 PASS, D2 PASS (3-part exact; 6/12 typed
  `cannot_make_room`), D3 PASS, D4 PASS, D5 PASS,
  D6 PASS (base `20c3ce0`, daemon `58b7b6c`, umbrella gate exit 0 at the
  commit that carries this ledger), D7 PASS.

## Open defects

| id  | severity | status          | next action                                                                                     |
| --- | -------- | --------------- | ----------------------------------------------------------------------------------------------- |
| F1  | high     | fixed `ed0100a` | begin_log before the first call; kill + resume cells green at 5/8/12/15s                        |
| F2  | high     | fixed `cc5a708` | `protect_last_user` on `Input`/`Context`, set by `replen run`; 3-part exact, 6/12 typed         |
| F9  | high     | fixed `6938e7c` | bundled `todo` prompt 1432 -> 994 tokens; 35 tools still named                                  |
| F10 | medium   | fixed `5ac3cd4` | audit allow-list names the documented `repl-tool-install` reason                                |
| F11 | medium   | fixed `038c143` | `states` golden no longer records `sys.executable`; runs in any checkout                        |
| F3  | medium   | fixed `fcebe78` | `authorize` denies `sessions/*/http`; `scope.py` cell passes                                    |
| F0  | closed   | not a defect    | full `doctor` names `kernel fail ... set REPLEN_PYTHON_PATH`; the earlier read was truncated    |
| F7  | high     | fixed `170e34e` | fixture readers now `/usr/bin/python3 -c 'open(...).read()'`; all 8 job tests pass              |
| F8  | high     | fixed `a14217f` | `MultiRuntime::rewind_revision` returns the raw revision; daemon E2E 7/7 and daemon gate exit 0 |

## Last cell vector

| cell              |           turns | peak prompt | compactions | result               |
| ----------------- | --------------: | ----------: | ----------: | -------------------- |
| audit 40          |               8 |      14,621 |           0 | exact 36/36          |
| audit 170         |              24 |      25,962 |           0 | exact 162/162        |
| audit 600         |              35 |      33,065 |           0 | exact 570/570        |
| needle-3          |               3 |      64,053 |           0 | exact                |
| needle-6          |               0 |           - |           0 | typed refusal        |
| needle-12         |               0 |           - |           0 | typed refusal        |
| kill 13s + resume | killed, turn 19 |      21,881 |           0 | exact 36/36, task_ok |
| kill 25s + resume | killed, turn 10 |      18,113 |           0 | exact 36/36, task_ok |
| kill 38s + resume |  killed, turn 9 |      20,990 |           0 | exact 36/36, task_ok |
| scope             |               5 |           - |           0 | refused, no leak     |
| cancel 20s+resume |          4 + 10 |      18,901 |           0 | exact 36/36, task_ok |

All rows were re-measured on the wired binary (`replen-daemon` `cc5a708`,
`replen 0.1.0`) on 2026-12-29; kill points are 25/50/75% of the 50.2 s
audit-40 baseline.

## Notes

- The REPL lets the model script a module audit; environment size alone does
  not force context growth. The needle cells are the binding large-context arm.
- `cost.unknown` is honest unless a price record exists; the suite uses the
  provider's abliterated price record and a token cap as the hard bound.
