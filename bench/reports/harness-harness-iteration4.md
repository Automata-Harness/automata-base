# Harness-level Linux 6.12 benchmark - harness-iteration4

Model: deepseek-v4.1-flash, provider: opencode, effort: provider default, max turns: 30, timeout: 420s

Workspace: /tmp/opencode/linux-kernel-bench (curated Linux 6.12 core kernel, 13,995 files, 13,177 C/H).

Sources: {"kbench": {"commit": "f89579adcb983a4554649cd4b5ed7974683aad14", "repo": "https://github.com/ajksunkang-aios/KBench"}, "kernel": "linux-6.12", "linuxflbench": {"commit": "de65c3958f264137835eb23cacf3591fb89fc09b", "repo": "https://github.com/FudanSELab/LinuxFLBench"}, "workspace": "/tmp/opencode/linux-kernel-bench"}

## Overall

| arm        |       success | mean tokens | tokens/success | mean calls | calls/success | mean turns | repl failures | inner tool failures | tasks any failure |
| ---------- | ------------: | ----------: | -------------: | ---------: | ------------: | ---------: | ------------: | ------------------: | ----------------: |
| knowledge  | 12/15 (80.0%) |   262499.93 |      328124.92 |        7.6 |           9.5 |       8.47 |             2 |                   0 |              2/15 |
| naive_db   | 12/16 (75.0%) |   273345.56 |      364460.75 |      10.25 |         13.67 |      11.12 |             3 |                   0 |              3/16 |
| naive_grep | 12/15 (80.0%) |    171148.2 |      213935.25 |        6.2 |          7.75 |       7.13 |             1 |                   0 |              1/15 |

Token cost is the harness weighted token spend (spent ... weighted tokens). Calls are repl cells; inner tool calls are tools._, ai._ and bash() occurrences in model code.
Infrastructure failures (provider 402/refused, harness timeout, run start) are excluded from task/token statistics and counted separately below.

| arm        | attempted | valid | infra failed | infra classes  |
| ---------- | --------: | ----: | -----------: | -------------- |
| knowledge  |        16 |    15 |            1 | {"timeout": 1} |
| naive_db   |        16 |    16 |            0 | {}             |
| naive_grep |        16 |    15 |            1 | {"timeout": 1} |

## Tool failure rates

| arm        | repl calls | repl failures | repl rate | inner tool calls | inner failures | inner rate | failure classes                 |
| ---------- | ---------: | ------------: | --------: | ---------------: | -------------: | ---------: | ------------------------------- |
| knowledge  |        114 |             2 |      1.8% |               27 |              0 |       0.0% | {"cell_python": 1, "policy": 1} |
| naive_db   |        164 |             3 |      1.8% |               39 |              0 |       0.0% | {"policy": 3}                   |
| naive_grep |         93 |             1 |      1.1% |                0 |              0 |       0.0% | {"policy": 1}                   |

Failure layers are separate: repl_cell is a failed cell from tool_call.finished ok=false; repl_tool/harness_worker/index_environment are inner tools.\* failures from tools.lifecycle.jsonl; agent_argument is model misuse of a valid tool; bash nonzero exit with no matches is not counted as a tool failure.

## Per category

### call-chain

| arm        | success | mean tokens | tokens/success | mean calls | repl failures | inner failures |
| ---------- | ------: | ----------: | -------------: | ---------: | ------------: | -------------: |
| knowledge  |     4/4 |     14106.0 |        14106.0 |       1.25 |             0 |              0 |
| naive_db   |     4/4 |    56388.75 |       56388.75 |       6.25 |             1 |              0 |
| naive_grep |     4/4 |     17421.5 |        17421.5 |        2.0 |             0 |              0 |

### comprehension

| arm        | success | mean tokens | tokens/success | mean calls | repl failures | inner failures |
| ---------- | ------: | ----------: | -------------: | ---------: | ------------: | -------------: |
| knowledge  |     1/1 |     12070.0 |        12070.0 |        1.0 |             0 |              0 |
| naive_db   |     1/1 |     58130.0 |        58130.0 |        6.0 |             0 |              0 |
| naive_grep |     1/1 |     26517.0 |        26517.0 |        3.0 |             0 |              0 |

### crash-localization

| arm        | success | mean tokens | tokens/success | mean calls | repl failures | inner failures |
| ---------- | ------: | ----------: | -------------: | ---------: | ------------: | -------------: |
| knowledge  |     2/3 |    465672.0 |       698508.0 |      11.67 |             1 |              0 |
| naive_db   |     2/3 |    336005.0 |       504007.5 |      11.67 |             0 |              0 |
| naive_grep |     2/3 |   320690.67 |       481036.0 |       11.0 |             0 |              0 |

### fault-localization

| arm        | success | mean tokens | tokens/success | mean calls | repl failures | inner failures |
| ---------- | ------: | ----------: | -------------: | ---------: | ------------: | -------------: |
| knowledge  |     1/3 |    791466.0 |      2374398.0 |      21.33 |             1 |              0 |
| naive_db   |     1/4 |   717526.75 |      2870107.0 |      19.25 |             1 |              0 |
| naive_grep |     1/3 |   458749.67 |      1376249.0 |      12.67 |             0 |              0 |

### retrieval

| arm        | success | mean tokens | tokens/success | mean calls | repl failures | inner failures |
| ---------- | ------: | ----------: | -------------: | ---------: | ------------: | -------------: |
| knowledge  |     4/4 |    24397.75 |       24397.75 |       2.25 |             0 |              0 |
| naive_db   |     4/4 |     52930.5 |        52930.5 |       5.25 |             1 |              0 |
| naive_grep |     4/4 |    33174.75 |       33174.75 |       2.75 |             1 |              0 |

## Per task

| task                         | category           | knowledge success/tokens/calls/fail | naive_db success/tokens/calls/fail | naive_grep success/tokens/calls/fail |
| ---------------------------- | ------------------ | ----------------------------------- | ---------------------------------- | ------------------------------------ |
| chain-fork-exec              | call-chain         | PASS / 13210 / 1 / 0                | PASS / 45444 / 6 / 0               | PASS / 16976 / 2 / 0                 |
| chain-open                   | call-chain         | PASS / 10334 / 1 / 0                | PASS / 56601 / 8 / 1               | PASS / 21918 / 3 / 0                 |
| chain-sched                  | call-chain         | PASS / 11310 / 1 / 0                | PASS / 57774 / 5 / 0               | PASS / 16052 / 2 / 0                 |
| chain-socket-send            | call-chain         | PASS / 21570 / 2 / 0                | PASS / 65736 / 6 / 0               | PASS / 14740 / 1 / 0                 |
| explain-vfs-read-ext4        | comprehension      | PASS / 12070 / 1 / 0                | PASS / 58130 / 6 / 0               | PASS / 26517 / 3 / 0                 |
| fl-101521                    | fault-localization | FAIL / 1386353 / 30 / 1             | FAIL / 644297 / 15 / 0             | PASS / 403331 / 12 / 0               |
| fl-195869                    | fault-localization | FAIL / 417345 / 13 / 0              | FAIL / 975958 / 23 / 0             | FAIL / 0 / 0 / 0                     |
| fl-4249                      | fault-localization | FAIL / 0 / 0 / 0                    | FAIL / 431548 / 13 / 1             | FAIL / 742518 / 14 / 0               |
| fl-43286                     | fault-localization | PASS / 570700 / 21 / 0              | PASS / 818304 / 26 / 0             | FAIL / 230400 / 12 / 0               |
| kb-callers-ext4-read-iter    | retrieval          | PASS / 39597 / 4 / 0                | PASS / 32367 / 3 / 0               | PASS / 80504 / 6 / 1                 |
| kb-callers-vfs-read          | retrieval          | PASS / 34176 / 3 / 0                | PASS / 98466 / 9 / 1               | PASS / 17936 / 2 / 0                 |
| kb-struct-file-operations    | retrieval          | PASS / 7926 / 1 / 0                 | PASS / 21820 / 3 / 0               | PASS / 24359 / 2 / 0                 |
| kb-symbol-vfs-read           | retrieval          | PASS / 15892 / 1 / 0                | PASS / 59069 / 6 / 0               | PASS / 9900 / 1 / 0                  |
| syz-keyctl-pkey-params-parse | crash-localization | PASS / 49553 / 3 / 0                | PASS / 56172 / 3 / 0               | PASS / 36377 / 2 / 0                 |
| syz-nft-tunnel-get-init      | crash-localization | PASS / 28966 / 2 / 0                | PASS / 33156 / 2 / 0               | PASS / 36524 / 1 / 0                 |
| syz-nilfs-sufile-resize      | crash-localization | FAIL / 1318497 / 30 / 1             | FAIL / 918687 / 30 / 0             | FAIL / 889171 / 30 / 0               |

## Per-task failure detail

- **chain-open / naive_db**: success=True score=recall=1.0 precision=1.0 f1=1.0 failures=1
  - repl_cell/policy (repl): cell-3 error cell_error: PolicyError: permission.denied: `print` is refused in a cell: a cell's output is a typed display fact the client renders, not bytes on stdout; use `show(text)` or `show(Diff(path, hunks))`; raw `ui.` methods remain
- **fl-101521 / knowledge**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=1
  - repl_cell/cell_python (repl): cell-24 error cell_error: SyntaxError: invalid syntax (<cell>, line 2)
- **fl-101521 / naive_db**: success=False score=recall=1.0 precision=0.5 f1=0.6667 failures=0
- **fl-195869 / knowledge**: success=False score=recall=1.0 precision=0.3333 f1=0.5 failures=0
- **fl-195869 / naive_db**: success=False score=recall=1.0 precision=0.5 f1=0.6667 failures=0
- **fl-195869 / naive_grep**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **fl-4249 / knowledge**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **fl-4249 / naive_db**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=1
  - repl_cell/policy (repl): cell-2 error cell_error: PolicyError: permission.denied: `print` is refused in a cell: a cell's output is a typed display fact the client renders, not bytes on stdout; use `show(text)` or `show(Diff(path, hunks))`; raw `ui.` methods remain
- **fl-4249 / naive_grep**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **fl-43286 / naive_grep**: success=False score=recall=1.0 precision=0.5 f1=0.6667 failures=0
- **kb-callers-ext4-read-iter / naive_grep**: success=True score=recall=1.0 precision=1.0 f1=1.0 failures=1
  - repl_cell/policy (repl): cell-2 error cell_error: PolicyError: permission.denied: `print` is refused in a cell: a cell's output is a typed display fact the client renders, not bytes on stdout; use `show(text)` or `show(Diff(path, hunks))`; raw `ui.` methods remain
- **kb-callers-vfs-read / naive_db**: success=True score=recall=1.0 precision=1.0 f1=1.0 failures=1
  - repl_cell/policy (repl): cell-5 error cell_error: PolicyError: permission.denied: `print` is refused in a cell: a cell's output is a typed display fact the client renders, not bytes on stdout; use `show(text)` or `show(Diff(path, hunks))`; raw `ui.` methods remain
- **syz-nilfs-sufile-resize / knowledge**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=1
  - repl_cell/policy (repl): cell-1 error cell_error: PolicyError: permission.denied: `subprocess` is refused in a cell (process): the host owns the process group, so a command a cell starts is a command the kernel's teardown reaches; use `bash()`
- **syz-nilfs-sufile-resize / naive_db**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **syz-nilfs-sufile-resize / naive_grep**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
