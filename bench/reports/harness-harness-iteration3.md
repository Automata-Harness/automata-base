# Harness-level Linux 6.12 benchmark - harness-iteration3

Model: deepseek-v4.1-flash-1214, provider: refuseless, effort: max, max turns: 30, timeout: 420s

Workspace: /tmp/opencode/linux-kernel-bench (curated Linux 6.12 core kernel, 13,995 files, 13,177 C/H).

Sources: {"kbench": {"commit": "f89579adcb983a4554649cd4b5ed7974683aad14", "repo": "https://github.com/ajksunkang-aios/KBench"}, "kernel": "linux-6.12", "linuxflbench": {"commit": "de65c3958f264137835eb23cacf3591fb89fc09b", "repo": "https://github.com/FudanSELab/LinuxFLBench"}, "workspace": "/tmp/opencode/linux-kernel-bench"}

## Overall

| arm        |      success | mean tokens | tokens/success | mean calls | calls/success | mean turns | repl failures | inner tool failures | tasks any failure |
| ---------- | -----------: | ----------: | -------------: | ---------: | ------------: | ---------: | ------------: | ------------------: | ----------------: |
| knowledge  | 9/16 (56.2%) |    23838.75 |        42380.0 |       2.31 |          4.11 |       2.88 |             1 |                   0 |              2/16 |
| naive_db   | 9/16 (56.2%) |    159416.0 |      283406.22 |       4.56 |          8.11 |       5.06 |             2 |                   0 |              2/16 |
| naive_grep | 9/16 (56.2%) |    197282.0 |      350723.56 |       5.38 |          9.56 |       5.94 |             0 |                   0 |              0/16 |

Token cost is the harness weighted token spend (spent ... weighted tokens). Calls are repl cells; inner tool calls are tools._, ai._ and bash() occurrences in model code.

## Tool failure rates

| arm        | repl calls | repl failures | repl rate | inner tool calls | inner failures | inner rate | failure classes                  |
| ---------- | ---------: | ------------: | --------: | ---------------: | -------------: | ---------: | -------------------------------- |
| knowledge  |         37 |             1 |      2.7% |               35 |              0 |       0.0% | {"cell_python": 1, "timeout": 1} |
| naive_db   |         73 |             2 |      2.7% |               33 |              0 |       0.0% | {"policy": 2}                    |
| naive_grep |         86 |             0 |      0.0% |                0 |              0 |       0.0% | {}                               |

Failure layers are separate: repl_cell is a failed cell from tool_call.finished ok=false; repl_tool/harness_worker/index_environment are inner tools.\* failures from tools.lifecycle.jsonl; agent_argument is model misuse of a valid tool; bash nonzero exit with no matches is not counted as a tool failure.

## Per category

### call-chain

| arm        | success | mean tokens | tokens/success | mean calls | repl failures | inner failures |
| ---------- | ------: | ----------: | -------------: | ---------: | ------------: | -------------: |
| knowledge  |     4/4 |     47575.0 |        47575.0 |       3.75 |             0 |              0 |
| naive_db   |     4/4 |     55721.0 |        55721.0 |        5.5 |             1 |              0 |
| naive_grep |     4/4 |     41255.0 |        41255.0 |       4.75 |             0 |              0 |

### comprehension

| arm        | success | mean tokens | tokens/success | mean calls | repl failures | inner failures |
| ---------- | ------: | ----------: | -------------: | ---------: | ------------: | -------------: |
| knowledge  |     1/1 |     41428.0 |        41428.0 |        3.0 |             0 |              0 |
| naive_db   |     1/1 |     60888.0 |        60888.0 |        6.0 |             0 |              0 |
| naive_grep |     1/1 |     40608.0 |        40608.0 |        4.0 |             0 |              0 |

### crash-localization

| arm        | success | mean tokens | tokens/success | mean calls | repl failures | inner failures |
| ---------- | ------: | ----------: | -------------: | ---------: | ------------: | -------------: |
| knowledge  |     0/3 |         0.0 |           None |        0.0 |             0 |              0 |
| naive_db   |     0/3 |         0.0 |           None |        0.0 |             0 |              0 |
| naive_grep |     0/3 |         0.0 |           None |        0.0 |             0 |              0 |

### fault-localization

| arm        | success | mean tokens | tokens/success | mean calls | repl failures | inner failures |
| ---------- | ------: | ----------: | -------------: | ---------: | ------------: | -------------: |
| knowledge  |     0/4 |         0.0 |           None |        0.0 |             0 |              0 |
| naive_db   |     0/4 |    523305.0 |           None |        7.0 |             0 |              0 |
| naive_grep |     0/4 |    524946.0 |           None |       7.25 |             0 |              0 |

### retrieval

| arm        | success | mean tokens | tokens/success | mean calls | repl failures | inner failures |
| ---------- | ------: | ----------: | -------------: | ---------: | ------------: | -------------: |
| knowledge  |     4/4 |     37423.0 |        37423.0 |       4.75 |             1 |              0 |
| naive_db   |     4/4 |     43416.0 |        43416.0 |       4.25 |             1 |              0 |
| naive_grep |     4/4 |    212775.0 |       212775.0 |        8.5 |             0 |              0 |

## Per task

| task                         | category           | knowledge success/tokens/calls/fail | naive_db success/tokens/calls/fail | naive_grep success/tokens/calls/fail |
| ---------------------------- | ------------------ | ----------------------------------- | ---------------------------------- | ------------------------------------ |
| chain-fork-exec              | call-chain         | PASS / 53528 / 3 / 0                | PASS / 59712 / 7 / 1               | PASS / 45952 / 6 / 0                 |
| chain-open                   | call-chain         | PASS / 40848 / 4 / 0                | PASS / 48516 / 4 / 0               | PASS / 40368 / 6 / 0                 |
| chain-sched                  | call-chain         | PASS / 60192 / 5 / 0                | PASS / 34396 / 5 / 0               | PASS / 38696 / 3 / 0                 |
| chain-socket-send            | call-chain         | PASS / 35732 / 3 / 0                | PASS / 80260 / 6 / 0               | PASS / 40004 / 4 / 0                 |
| explain-vfs-read-ext4        | comprehension      | PASS / 41428 / 3 / 0                | PASS / 60888 / 6 / 0               | PASS / 40608 / 4 / 0                 |
| fl-101521                    | fault-localization | FAIL / 0 / 0 / 0                    | FAIL / 2093220 / 28 / 0            | FAIL / 2099784 / 29 / 0              |
| fl-195869                    | fault-localization | FAIL / 0 / 0 / 0                    | FAIL / 0 / 0 / 0                   | FAIL / 0 / 0 / 0                     |
| fl-4249                      | fault-localization | FAIL / 0 / 0 / 0                    | FAIL / 0 / 0 / 0                   | FAIL / 0 / 0 / 0                     |
| fl-43286                     | fault-localization | FAIL / 0 / 0 / 0                    | FAIL / 0 / 0 / 0                   | FAIL / 0 / 0 / 0                     |
| kb-callers-ext4-read-iter    | retrieval          | PASS / 62908 / 6 / 0                | PASS / 26032 / 3 / 0               | PASS / 641560 / 19 / 0               |
| kb-callers-vfs-read          | retrieval          | PASS / 54456 / 7 / 0                | PASS / 94108 / 7 / 1               | PASS / 156452 / 11 / 0               |
| kb-struct-file-operations    | retrieval          | PASS / 11952 / 2 / 0                | PASS / 18672 / 3 / 0               | PASS / 27956 / 2 / 0                 |
| kb-symbol-vfs-read           | retrieval          | PASS / 20376 / 4 / 1                | PASS / 34852 / 4 / 0               | PASS / 25132 / 2 / 0                 |
| syz-keyctl-pkey-params-parse | crash-localization | FAIL / 0 / 0 / 0                    | FAIL / 0 / 0 / 0                   | FAIL / 0 / 0 / 0                     |
| syz-nft-tunnel-get-init      | crash-localization | FAIL / 0 / 0 / 0                    | FAIL / 0 / 0 / 0                   | FAIL / 0 / 0 / 0                     |
| syz-nilfs-sufile-resize      | crash-localization | FAIL / 0 / 0 / 0                    | FAIL / 0 / 0 / 0                   | FAIL / 0 / 0 / 0                     |

## Per-task failure detail

- **chain-fork-exec / naive_db**: success=True score=recall=1.0 precision=1.0 f1=1.0 failures=1
  - repl_cell/policy (repl): cell-6 error cell_error: PolicyError: permission.denied: `print` is refused in a cell: a cell's output is a typed display fact the client renders, not bytes on stdout; use `show(text)` or `show(Diff(path, hunks))`; raw `ui.` methods remain
- **fl-101521 / knowledge**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=1
  - runner/timeout (replen run): exceeded 420s timeout
- **fl-101521 / naive_db**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **fl-101521 / naive_grep**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **fl-195869 / knowledge**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **fl-195869 / naive_db**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **fl-195869 / naive_grep**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **fl-4249 / knowledge**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **fl-4249 / naive_db**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **fl-4249 / naive_grep**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **fl-43286 / knowledge**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **fl-43286 / naive_db**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **fl-43286 / naive_grep**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **kb-callers-vfs-read / naive_db**: success=True score=recall=1.0 precision=1.0 f1=1.0 failures=1
  - repl_cell/policy (repl): cell-3 error cell_error: PolicyError: permission.denied: `print` is refused in a cell: a cell's output is a typed display fact the client renders, not bytes on stdout; use `show(text)` or `show(Diff(path, hunks))`; raw `ui.` methods remain
- **kb-symbol-vfs-read / knowledge**: success=True score=recall=1.0 precision=1.0 f1=1.0 failures=1
  - repl_cell/cell_python (repl): cell-2 error cell_error: SyntaxError: 'return' outside function (<cell>, line 1)
- **syz-keyctl-pkey-params-parse / knowledge**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **syz-keyctl-pkey-params-parse / naive_db**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **syz-keyctl-pkey-params-parse / naive_grep**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **syz-nft-tunnel-get-init / knowledge**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **syz-nft-tunnel-get-init / naive_db**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **syz-nft-tunnel-get-init / naive_grep**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **syz-nilfs-sufile-resize / knowledge**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **syz-nilfs-sufile-resize / naive_db**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **syz-nilfs-sufile-resize / naive_grep**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
