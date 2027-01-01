# Harness-level Linux 6.12 benchmark - harness-iteration6

Model: deepseek-v4.1-flash, provider: opencode, effort: provider default, max turns: 10, timeout: 90.0s

Workspace: /tmp/opencode/linux-kernel-bench (curated Linux 6.12 core kernel, 13,995 files, 13,177 C/H).

Sources: {"kbench": {"commit": "f89579adcb983a4554649cd4b5ed7974683aad14", "repo": "https://github.com/ajksunkang-aios/KBench"}, "kernel": "linux-6.12", "linuxflbench": {"commit": "de65c3958f264137835eb23cacf3591fb89fc09b", "repo": "https://github.com/FudanSELab/LinuxFLBench"}, "workspace": "/tmp/opencode/linux-kernel-bench"}

## Overall

| arm        |        success | mean tokens | tokens/success | mean calls | calls/success | mean turns | repl failures | inner tool failures | tasks any failure |
| ---------- | -------------: | ----------: | -------------: | ---------: | ------------: | ---------: | ------------: | ------------------: | ----------------: |
| knowledge  | 11/11 (100.0%) |    31885.09 |       31885.09 |        2.0 |           2.0 |        3.0 |             0 |                   0 |              0/11 |
| naive_db   |  10/15 (66.7%) |    89887.47 |       134831.2 |       6.13 |           9.2 |        6.8 |             0 |                   0 |              0/15 |
| naive_grep |  10/14 (71.4%) |    75190.57 |       105266.8 |       4.64 |           6.5 |       5.36 |             3 |                   0 |              1/14 |

Token cost is the harness weighted token spend (spent ... weighted tokens). Calls are repl cells; inner tool calls are tools._, ai._ and bash() occurrences in model code.
Infrastructure failures (provider 402/refused, harness timeout, run start) are excluded from task/token statistics and counted separately below.

| arm        | attempted | valid | infra failed | infra classes  |
| ---------- | --------: | ----: | -----------: | -------------- |
| knowledge  |        16 |    11 |            5 | {"timeout": 5} |
| naive_db   |        16 |    15 |            1 | {"timeout": 1} |
| naive_grep |        16 |    14 |            2 | {"timeout": 2} |

## Token decomposition (mean per valid row)

| arm        |           fresh input x4 | cache read x1 | output x12 | reasoning x12 | incomplete usage rows |
| ---------- | -----------------------: | ------------: | ---------: | ------------: | --------------------: |
| knowledge  |  21686.18 (fresh 3135.0) |       9146.18 |   10198.91 |       7720.36 |                     0 |
| naive_db   | 70126.67 (fresh 8686.87) |       35379.2 |    19760.8 |       12663.2 |                     0 |
| naive_grep | 56787.71 (fresh 7275.79) |      27684.57 |   18402.86 |       11964.0 |                     0 |

Weighted input contributes fresh input at 4x and cache reads at 1x; output (including reasoning) contributes 12x.

## Tool failure rates

| arm        | repl calls | repl failures | repl rate | inner tool calls | inner failures | inner rate | failure classes |
| ---------- | ---------: | ------------: | --------: | ---------------: | -------------: | ---------: | --------------- |
| knowledge  |         22 |             0 |      0.0% |               15 |              0 |       0.0% | {}              |
| naive_db   |         92 |             0 |      0.0% |               40 |              0 |       0.0% | {}              |
| naive_grep |         65 |             3 |      4.6% |                0 |              0 |       0.0% | {"policy": 3}   |

Failure layers are separate: repl_cell is a failed cell from tool_call.finished ok=false; repl_tool/harness_worker/index_environment are inner tools.\* failures from tools.lifecycle.jsonl; agent_argument is model misuse of a valid tool; bash nonzero exit with no matches is not counted as a tool failure.

## Per category

### call-chain

| arm        | success | mean tokens | tokens/success | mean calls | repl failures | inner failures |
| ---------- | ------: | ----------: | -------------: | ---------: | ------------: | -------------: |
| knowledge  |     4/4 |     10726.0 |        10726.0 |        1.0 |             0 |              0 |
| naive_db   |     4/4 |     41826.0 |        41826.0 |       4.25 |             0 |              0 |
| naive_grep |     4/4 |     29313.0 |        29313.0 |        3.0 |             3 |              0 |

### comprehension

| arm        | success | mean tokens | tokens/success | mean calls | repl failures | inner failures |
| ---------- | ------: | ----------: | -------------: | ---------: | ------------: | -------------: |
| knowledge  |     1/1 |     21812.0 |        21812.0 |        1.0 |             0 |              0 |
| naive_db   |     1/1 |    113216.0 |       113216.0 |        8.0 |             0 |              0 |
| naive_grep |     1/1 |     26796.0 |        26796.0 |        3.0 |             0 |              0 |

### crash-localization

| arm        | success | mean tokens | tokens/success | mean calls | repl failures | inner failures |
| ---------- | ------: | ----------: | -------------: | ---------: | ------------: | -------------: |
| knowledge  |     1/1 |     92060.0 |        92060.0 |        4.0 |             0 |              0 |
| naive_db   |     1/2 |    118904.0 |       237808.0 |        6.0 |             0 |              0 |
| naive_grep |     1/2 |    127116.0 |       254232.0 |        6.5 |             0 |              0 |

### fault-localization

| arm        | success | mean tokens | tokens/success | mean calls | repl failures | inner failures |
| ---------- | ------: | ----------: | -------------: | ---------: | ------------: | -------------: |
| knowledge  |     1/1 |    135812.0 |       135812.0 |        7.0 |             0 |              0 |
| naive_db   |     0/4 |    165970.0 |           None |       10.0 |             0 |              0 |
| naive_grep |     0/3 |   196545.33 |           None |       10.0 |             0 |              0 |

### retrieval

| arm        | success | mean tokens | tokens/success | mean calls | repl failures | inner failures |
| ---------- | ------: | ----------: | -------------: | ---------: | ------------: | -------------: |
| knowledge  |     4/4 |     14537.0 |        14537.0 |        1.5 |             0 |              0 |
| naive_db   |     4/4 |     41526.0 |        41526.0 |       3.75 |             0 |              0 |
| naive_grep |     4/4 |     16188.0 |        16188.0 |       1.75 |             0 |              0 |

## Per task

| task                         | category           | knowledge success/tokens/calls/fail | naive_db success/tokens/calls/fail | naive_grep success/tokens/calls/fail |
| ---------------------------- | ------------------ | ----------------------------------- | ---------------------------------- | ------------------------------------ |
| chain-fork-exec              | call-chain         | PASS / 11284 / 1 / 0                | PASS / 39328 / 4 / 0               | PASS / 21008 / 2 / 0                 |
| chain-open                   | call-chain         | PASS / 10964 / 1 / 0                | PASS / 34820 / 4 / 0               | PASS / 14956 / 1 / 0                 |
| chain-sched                  | call-chain         | PASS / 10452 / 1 / 0                | PASS / 66240 / 6 / 0               | PASS / 53452 / 7 / 3                 |
| chain-socket-send            | call-chain         | PASS / 10204 / 1 / 0                | PASS / 26916 / 3 / 0               | PASS / 27836 / 2 / 0                 |
| explain-vfs-read-ext4        | comprehension      | PASS / 21812 / 1 / 0                | PASS / 113216 / 8 / 0              | PASS / 26796 / 3 / 0                 |
| fl-101521                    | fault-localization | FAIL / 201516 / 0 / 1               | FAIL / 195080 / 10 / 0             | FAIL / 260360 / 10 / 0               |
| fl-195869                    | fault-localization | FAIL / 179592 / 0 / 0               | FAIL / 149808 / 10 / 0             | FAIL / 247136 / 0 / 0                |
| fl-4249                      | fault-localization | FAIL / 230180 / 0 / 0               | FAIL / 170780 / 10 / 0             | FAIL / 206264 / 10 / 0               |
| fl-43286                     | fault-localization | PASS / 135812 / 7 / 0               | FAIL / 148212 / 10 / 0             | FAIL / 123012 / 10 / 0               |
| kb-callers-ext4-read-iter    | retrieval          | PASS / 21068 / 2 / 0                | PASS / 12800 / 1 / 0               | PASS / 24552 / 2 / 0                 |
| kb-callers-vfs-read          | retrieval          | PASS / 9828 / 1 / 0                 | PASS / 95212 / 6 / 0               | PASS / 24876 / 3 / 0                 |
| kb-struct-file-operations    | retrieval          | PASS / 16468 / 2 / 0                | PASS / 26604 / 4 / 0               | PASS / 5348 / 1 / 0                  |
| kb-symbol-vfs-read           | retrieval          | PASS / 10784 / 1 / 0                | PASS / 31488 / 4 / 0               | PASS / 9976 / 1 / 0                  |
| syz-keyctl-pkey-params-parse | crash-localization | FAIL / 127312 / 0 / 0               | FAIL / 94792 / 0 / 0               | FAIL / 137028 / 0 / 0                |
| syz-nft-tunnel-get-init      | crash-localization | PASS / 92060 / 4 / 0                | PASS / 53316 / 2 / 0               | PASS / 61600 / 3 / 0                 |
| syz-nilfs-sufile-resize      | crash-localization | FAIL / 213176 / 0 / 0               | FAIL / 184492 / 10 / 0             | FAIL / 192632 / 10 / 0               |

## Per-task failure detail

- **chain-sched / naive_grep**: success=True score=recall=1.0 precision=1.0 f1=1.0 failures=3
  - repl_cell/policy (repl): cell-1 error cell_error: PolicyError: permission.denied: `print` is refused in a cell: a cell's output is a typed display fact the client renders, not bytes on stdout; use `show(text)` or `show(Diff(path, hunks))`; raw `ui.` methods remain
  - repl_cell/policy (repl): cell-3 error cell_error: PolicyError: permission.denied: `subprocess` is refused in a cell (process): the host owns the process group, so a command a cell starts is a command the kernel's teardown reaches; use `bash()`
  - repl_cell/policy (repl): cell-6 error cell_error: PolicyError: permission.denied: `print` is refused in a cell: a cell's output is a typed display fact the client renders, not bytes on stdout; use `show(text)` or `show(Diff(path, hunks))`; raw `ui.` methods remain
- **fl-101521 / knowledge**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=1
  - repl_tool/agent_argument (tools.knowledge.search): ValueError: aspects must contain at least one non-empty query
- **fl-101521 / naive_db**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **fl-101521 / naive_grep**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **fl-195869 / knowledge**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **fl-195869 / naive_db**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **fl-195869 / naive_grep**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **fl-4249 / knowledge**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **fl-4249 / naive_db**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **fl-4249 / naive_grep**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **fl-43286 / naive_db**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **fl-43286 / naive_grep**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **syz-keyctl-pkey-params-parse / knowledge**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **syz-keyctl-pkey-params-parse / naive_db**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **syz-keyctl-pkey-params-parse / naive_grep**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **syz-nilfs-sufile-resize / knowledge**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **syz-nilfs-sufile-resize / naive_db**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **syz-nilfs-sufile-resize / naive_grep**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
