# Harness-level Linux 6.12 benchmark - harness-iteration5

Model: deepseek-v4.1-flash, provider: opencode, effort: provider default, max turns: 10, timeout: 75.0s

Workspace: /tmp/opencode/linux-kernel-bench (curated Linux 6.12 core kernel, 13,995 files, 13,177 C/H).

Sources: {"kbench": {"commit": "f89579adcb983a4554649cd4b5ed7974683aad14", "repo": "https://github.com/ajksunkang-aios/KBench"}, "kernel": "linux-6.12", "linuxflbench": {"commit": "de65c3958f264137835eb23cacf3591fb89fc09b", "repo": "https://github.com/FudanSELab/LinuxFLBench"}, "workspace": "/tmp/opencode/linux-kernel-bench"}

## Overall

| arm        |       success | mean tokens | tokens/success | mean calls | calls/success | mean turns | repl failures | inner tool failures | tasks any failure |
| ---------- | ------------: | ----------: | -------------: | ---------: | ------------: | ---------: | ------------: | ------------------: | ----------------: |
| knowledge  | 11/13 (84.6%) |    68587.08 |       81057.45 |       3.31 |          3.91 |       4.15 |             4 |                   0 |              2/13 |
| naive_db   | 10/15 (66.7%) |     97440.8 |       146161.2 |       6.93 |          10.4 |       7.33 |             2 |                   0 |              2/15 |
| naive_grep | 12/16 (75.0%) |    75205.75 |      100274.33 |       4.56 |          6.08 |       5.31 |             2 |                   0 |              1/16 |

Token cost is the harness weighted token spend (spent ... weighted tokens). Calls are repl cells; inner tool calls are tools._, ai._ and bash() occurrences in model code.
Infrastructure failures (provider 402/refused, harness timeout, run start) are excluded from task/token statistics and counted separately below.

| arm        | attempted | valid | infra failed | infra classes  |
| ---------- | --------: | ----: | -----------: | -------------- |
| knowledge  |        16 |    13 |            3 | {"timeout": 3} |
| naive_db   |        16 |    15 |            1 | {"timeout": 1} |
| naive_grep |        16 |    16 |            0 | {}             |

## Tool failure rates

| arm        | repl calls | repl failures | repl rate | inner tool calls | inner failures | inner rate | failure classes                 |
| ---------- | ---------: | ------------: | --------: | ---------------: | -------------: | ---------: | ------------------------------- |
| knowledge  |         43 |             4 |      9.3% |               23 |              0 |       0.0% | {"cell_python": 1, "other": 3}  |
| naive_db   |        104 |             2 |      1.9% |               45 |              0 |       0.0% | {"policy": 2}                   |
| naive_grep |         73 |             2 |      2.7% |                0 |              0 |       0.0% | {"cell_python": 1, "policy": 1} |

Failure layers are separate: repl_cell is a failed cell from tool_call.finished ok=false; repl_tool/harness_worker/index_environment are inner tools.\* failures from tools.lifecycle.jsonl; agent_argument is model misuse of a valid tool; bash nonzero exit with no matches is not counted as a tool failure.

## Per category

### call-chain

| arm        | success | mean tokens | tokens/success | mean calls | repl failures | inner failures |
| ---------- | ------: | ----------: | -------------: | ---------: | ------------: | -------------: |
| knowledge  |     4/4 |     12645.0 |        12645.0 |        1.0 |             0 |              0 |
| naive_db   |     3/4 |     79154.0 |      105538.67 |       6.75 |             0 |              0 |
| naive_grep |     4/4 |     18814.0 |        18814.0 |        2.0 |             0 |              0 |

### comprehension

| arm        | success | mean tokens | tokens/success | mean calls | repl failures | inner failures |
| ---------- | ------: | ----------: | -------------: | ---------: | ------------: | -------------: |
| knowledge  |     1/1 |     18376.0 |        18376.0 |        2.0 |             1 |              0 |
| naive_db   |     1/1 |     57652.0 |        57652.0 |        5.0 |             0 |              0 |
| naive_grep |     1/1 |     30684.0 |        30684.0 |        3.0 |             0 |              0 |

### crash-localization

| arm        | success | mean tokens | tokens/success | mean calls | repl failures | inner failures |
| ---------- | ------: | ----------: | -------------: | ---------: | ------------: | -------------: |
| knowledge  |     1/1 |     35652.0 |        35652.0 |        2.0 |             0 |              0 |
| naive_db   |     1/3 |    133816.0 |       401448.0 |       7.33 |             0 |              0 |
| naive_grep |     2/3 |   121398.67 |       182098.0 |        5.0 |             0 |              0 |

### fault-localization

| arm        | success | mean tokens | tokens/success | mean calls | repl failures | inner failures |
| ---------- | ------: | ----------: | -------------: | ---------: | ------------: | -------------: |
| knowledge  |     1/3 |   235669.33 |       707008.0 |       9.33 |             0 |              0 |
| naive_db   |     1/3 |   171942.67 |       515828.0 |       10.0 |             1 |              0 |
| naive_grep |     1/4 |    168708.0 |       674832.0 |       9.75 |             2 |              0 |

### retrieval

| arm        | success | mean tokens | tokens/success | mean calls | repl failures | inner failures |
| ---------- | ------: | ----------: | -------------: | ---------: | ------------: | -------------: |
| knowledge  |     4/4 |     20004.0 |        20004.0 |       1.75 |             3 |              0 |
| naive_db   |     4/4 |     42517.0 |        42517.0 |        5.0 |             1 |              0 |
| naive_grep |     4/4 |     14581.0 |        14581.0 |        2.0 |             0 |              0 |

## Per task

| task                         | category           | knowledge success/tokens/calls/fail | naive_db success/tokens/calls/fail | naive_grep success/tokens/calls/fail |
| ---------------------------- | ------------------ | ----------------------------------- | ---------------------------------- | ------------------------------------ |
| chain-fork-exec              | call-chain         | PASS / 11632 / 1 / 0                | FAIL / 117480 / 10 / 0             | PASS / 11096 / 1 / 0                 |
| chain-open                   | call-chain         | PASS / 14864 / 1 / 0                | PASS / 98260 / 5 / 0               | PASS / 19892 / 2 / 0                 |
| chain-sched                  | call-chain         | PASS / 11412 / 1 / 0                | PASS / 48608 / 7 / 0               | PASS / 31528 / 3 / 0                 |
| chain-socket-send            | call-chain         | PASS / 12672 / 1 / 0                | PASS / 52268 / 5 / 0               | PASS / 12740 / 2 / 0                 |
| explain-vfs-read-ext4        | comprehension      | PASS / 18376 / 2 / 1                | PASS / 57652 / 5 / 0               | PASS / 30684 / 3 / 0                 |
| fl-101521                    | fault-localization | FAIL / 0 / 0 / 0                    | FAIL / 201372 / 10 / 1             | FAIL / 138552 / 10 / 2               |
| fl-195869                    | fault-localization | FAIL / 298088 / 10 / 0              | FAIL / 0 / 0 / 0                   | FAIL / 193272 / 10 / 0               |
| fl-4249                      | fault-localization | FAIL / 218272 / 10 / 0              | FAIL / 147324 / 10 / 0             | FAIL / 205024 / 10 / 0               |
| fl-43286                     | fault-localization | PASS / 190648 / 8 / 0               | PASS / 167132 / 10 / 0             | PASS / 137984 / 9 / 0                |
| kb-callers-ext4-read-iter    | retrieval          | PASS / 30124 / 3 / 3                | PASS / 43620 / 4 / 0               | PASS / 16300 / 3 / 0                 |
| kb-callers-vfs-read          | retrieval          | PASS / 25884 / 2 / 0                | PASS / 45852 / 5 / 1               | PASS / 28116 / 3 / 0                 |
| kb-struct-file-operations    | retrieval          | PASS / 11468 / 1 / 0                | PASS / 39952 / 5 / 0               | PASS / 5676 / 1 / 0                  |
| kb-symbol-vfs-read           | retrieval          | PASS / 12540 / 1 / 0                | PASS / 40644 / 6 / 0               | PASS / 8232 / 1 / 0                  |
| syz-keyctl-pkey-params-parse | crash-localization | FAIL / 0 / 0 / 0                    | FAIL / 206604 / 10 / 0             | PASS / 58904 / 3 / 0                 |
| syz-nft-tunnel-get-init      | crash-localization | PASS / 35652 / 2 / 0                | PASS / 31972 / 2 / 0               | PASS / 27052 / 2 / 0                 |
| syz-nilfs-sufile-resize      | crash-localization | FAIL / 0 / 0 / 0                    | FAIL / 162872 / 10 / 0             | FAIL / 278240 / 10 / 0               |

## Per-task failure detail

- **chain-fork-exec / naive_db**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **explain-vfs-read-ext4 / knowledge**: success=True score=recall=1.0 precision=1.0 f1=1.0 failures=1
  - repl_cell/cell_python (repl): cell-1 error cell_error: SyntaxError: 'return' outside function (<cell>, line 2)
- **fl-101521 / knowledge**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **fl-101521 / naive_db**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=1
  - repl_cell/policy (repl): cell-4 error cell_error: PolicyError: permission.denied: `print` is refused in a cell: a cell's output is a typed display fact the client renders, not bytes on stdout; use `show(text)` or `show(Diff(path, hunks))`; raw `ui.` methods remain
- **fl-101521 / naive_grep**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=2
  - repl_cell/policy (repl): cell-1 error cell_error: PolicyError: permission.denied: `print` is refused in a cell: a cell's output is a typed display fact the client renders, not bytes on stdout; use `show(text)` or `show(Diff(path, hunks))`; raw `ui.` methods remain
  - repl_cell/cell_python (repl): cell-2 error cell_error: SyntaxError: 'return' outside function (<cell>, line 1)
- **fl-195869 / knowledge**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **fl-195869 / naive_db**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **fl-195869 / naive_grep**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **fl-4249 / knowledge**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **fl-4249 / naive_db**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **fl-4249 / naive_grep**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **kb-callers-ext4-read-iter / knowledge**: success=True score=recall=1.0 precision=1.0 f1=1.0 failures=3
  - repl_cell/other (repl): kernel.failed: the deadline for a cell passed
  - repl_cell/other (repl): kernel.failed: the kernel is already closed
  - repl_cell/other (repl): kernel.failed: the kernel is already closed
- **kb-callers-vfs-read / naive_db**: success=True score=recall=1.0 precision=1.0 f1=1.0 failures=1
  - repl_cell/policy (repl): cell-4 error cell_error: PolicyError: permission.denied: `print` is refused in a cell: a cell's output is a typed display fact the client renders, not bytes on stdout; use `show(text)` or `show(Diff(path, hunks))`; raw `ui.` methods remain
- **syz-keyctl-pkey-params-parse / knowledge**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **syz-keyctl-pkey-params-parse / naive_db**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **syz-nilfs-sufile-resize / knowledge**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **syz-nilfs-sufile-resize / naive_db**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **syz-nilfs-sufile-resize / naive_grep**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
