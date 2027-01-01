# Harness-level Linux 6.12 benchmark - harness-iteration2

Model: deepseek-v4.1-flash-1214, provider: refuseless, effort: max, max turns: 30, timeout: 420s

Workspace: /tmp/opencode/linux-kernel-bench (curated Linux 6.12 core kernel, 13,995 files, 13,177 C/H).

Sources: {"kbench": {"commit": "f89579adcb983a4554649cd4b5ed7974683aad14", "repo": "https://github.com/ajksunkang-aios/KBench"}, "kernel": "linux-6.12", "linuxflbench": {"commit": "de65c3958f264137835eb23cacf3591fb89fc09b", "repo": "https://github.com/FudanSELab/LinuxFLBench"}, "workspace": "/tmp/opencode/linux-kernel-bench"}

## Overall

| arm        |       success | mean tokens | tokens/success | mean calls | calls/success | mean turns | repl failures | inner tool failures | tasks any failure |
| ---------- | ------------: | ----------: | -------------: | ---------: | ------------: | ---------: | ------------: | ------------------: | ----------------: |
| knowledge  |  9/16 (56.2%) |   690756.25 |     1228011.11 |      13.12 |         23.33 |      13.62 |             2 |                   0 |              3/16 |
| naive_db   |  9/16 (56.2%) |   694067.75 |     1233898.22 |      14.12 |         25.11 |      14.69 |             2 |                   0 |              3/16 |
| naive_grep | 10/16 (62.5%) |   640979.88 |      1025567.8 |      12.75 |          20.4 |      13.38 |             0 |                   0 |              1/16 |

Token cost is the harness weighted token spend (spent ... weighted tokens). Calls are repl cells; inner tool calls are tools._, ai._ and bash() occurrences in model code.

## Tool failure rates

| arm        | repl calls | repl failures | repl rate | inner tool calls | inner failures | inner rate | failure classes                               |
| ---------- | ---------: | ------------: | --------: | ---------------: | -------------: | ---------: | --------------------------------------------- |
| knowledge  |        210 |             2 |      0.9% |               58 |              0 |       0.0% | {"cell_python": 1, "policy": 1, "timeout": 1} |
| naive_db   |        226 |             2 |      0.9% |               44 |              0 |       0.0% | {"policy": 2, "timeout": 1}                   |
| naive_grep |        204 |             0 |      0.0% |                0 |              0 |       0.0% | {"timeout": 1}                                |

Failure layers are separate: repl_cell is a failed cell from tool_call.finished ok=false; repl_tool/harness_worker/index_environment are inner tools.\* failures from tools.lifecycle.jsonl; agent_argument is model misuse of a valid tool; bash nonzero exit with no matches is not counted as a tool failure.

## Per category

### call-chain

| arm        | success | mean tokens | tokens/success | mean calls | repl failures | inner failures |
| ---------- | ------: | ----------: | -------------: | ---------: | ------------: | -------------: |
| knowledge  |     4/4 |     42851.0 |        42851.0 |       3.75 |             1 |              0 |
| naive_db   |     4/4 |     83396.0 |        83396.0 |       6.75 |             0 |              0 |
| naive_grep |     4/4 |     53512.0 |        53512.0 |       4.25 |             0 |              0 |

### comprehension

| arm        | success | mean tokens | tokens/success | mean calls | repl failures | inner failures |
| ---------- | ------: | ----------: | -------------: | ---------: | ------------: | -------------: |
| knowledge  |     1/1 |    113308.0 |       113308.0 |       10.0 |             0 |              0 |
| naive_db   |     1/1 |     84368.0 |        84368.0 |        6.0 |             0 |              0 |
| naive_grep |     1/1 |     54464.0 |        54464.0 |        5.0 |             0 |              0 |

### crash-patch

| arm        | success | mean tokens | tokens/success | mean calls | repl failures | inner failures |
| ---------- | ------: | ----------: | -------------: | ---------: | ------------: | -------------: |
| knowledge  |     0/3 |  1894329.33 |           None |      26.67 |             1 |              0 |
| naive_db   |     0/3 |   1346620.0 |           None |      18.67 |             0 |              0 |
| naive_grep |     0/3 |  1218046.67 |           None |       20.0 |             0 |              0 |

### fault-localization

| arm        | success | mean tokens | tokens/success | mean calls | repl failures | inner failures |
| ---------- | ------: | ----------: | -------------: | ---------: | ------------: | -------------: |
| knowledge  |     0/4 |   1238590.0 |           None |       22.5 |             0 |              0 |
| naive_db   |     0/4 |   1611997.0 |           None |       29.5 |             1 |              0 |
| naive_grep |     1/4 |   1343565.5 |      5374262.0 |       22.0 |             0 |              0 |

### retrieval

| arm        | success | mean tokens | tokens/success | mean calls | repl failures | inner failures |
| ---------- | ------: | ----------: | -------------: | ---------: | ------------: | -------------: |
| knowledge  |     4/4 |     32510.0 |        32510.0 |       3.75 |             0 |              0 |
| naive_db   |     4/4 |     49821.0 |        49821.0 |       4.75 |             1 |              0 |
| naive_grep |     4/4 |    239691.0 |       239691.0 |        8.5 |             0 |              0 |

## Per task

| task                      | category           | knowledge success/tokens/calls/fail | naive_db success/tokens/calls/fail | naive_grep success/tokens/calls/fail |
| ------------------------- | ------------------ | ----------------------------------- | ---------------------------------- | ------------------------------------ |
| chain-fork-exec           | call-chain         | PASS / 53372 / 6 / 0                | PASS / 54192 / 6 / 0               | PASS / 44684 / 3 / 0                 |
| chain-open                | call-chain         | PASS / 26052 / 3 / 0                | PASS / 134936 / 10 / 0             | PASS / 45016 / 2 / 0                 |
| chain-sched               | call-chain         | PASS / 26112 / 3 / 0                | PASS / 28172 / 3 / 0               | PASS / 48152 / 5 / 0                 |
| chain-socket-send         | call-chain         | PASS / 65868 / 3 / 1                | PASS / 116284 / 8 / 0              | PASS / 76196 / 7 / 0                 |
| explain-vfs-read-ext4     | comprehension      | PASS / 113308 / 10 / 0              | PASS / 84368 / 6 / 0               | PASS / 54464 / 5 / 0                 |
| fl-101521                 | fault-localization | FAIL / 1661708 / 30 / 0             | FAIL / 1601020 / 30 / 0            | FAIL / 2050572 / 30 / 0              |
| fl-195869                 | fault-localization | FAIL / 0 / 0 / 0                    | FAIL / 1321532 / 30 / 1            | FAIL / 0 / 0 / 0                     |
| fl-4249                   | fault-localization | FAIL / 1796456 / 30 / 0             | FAIL / 2088384 / 28 / 0            | FAIL / 1740568 / 30 / 0              |
| fl-43286                  | fault-localization | FAIL / 1496196 / 30 / 0             | FAIL / 1437052 / 30 / 0            | PASS / 1583122 / 28 / 0              |
| kb-callers-ext4-read-iter | retrieval          | PASS / 59136 / 8 / 0                | PASS / 86600 / 7 / 1               | PASS / 813664 / 23 / 0               |
| kb-callers-vfs-read       | retrieval          | PASS / 27776 / 3 / 0                | PASS / 29704 / 3 / 0               | PASS / 105128 / 6 / 0                |
| kb-struct-file-operations | retrieval          | PASS / 24452 / 2 / 0                | PASS / 18728 / 3 / 0               | PASS / 24768 / 2 / 0                 |
| kb-symbol-vfs-read        | retrieval          | PASS / 18676 / 2 / 0                | PASS / 64252 / 6 / 0               | PASS / 15204 / 3 / 0                 |
| syz-act-ctinfo-search     | crash-patch        | FAIL / 1953548 / 30 / 1             | FAIL / 2233968 / 26 / 0            | FAIL / 2003832 / 30 / 0              |
| syz-nft-tunnel-get-init   | crash-patch        | FAIL / 2042752 / 20 / 0             | FAIL / 1805892 / 30 / 0            | FAIL / 0 / 0 / 0                     |
| syz-udf-find-entry-oob    | crash-patch        | FAIL / 1686688 / 30 / 0             | FAIL / 0 / 0 / 0                   | FAIL / 1650308 / 30 / 0              |

## Per-task failure detail

- **chain-socket-send / knowledge**: success=True score=recall=1.0 precision=1.0 f1=1.0 failures=1
  - repl_cell/cell_python (repl): cell-2 error cell_error: NameError: name 'zorg' is not defined
- **fl-101521 / knowledge**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **fl-101521 / naive_db**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **fl-101521 / naive_grep**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **fl-195869 / knowledge**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=1
  - runner/timeout (replen run): exceeded 420s timeout
- **fl-195869 / naive_db**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=1
  - repl_cell/policy (repl): cell-6 error cell_error: PolicyError: permission.denied: `print` is refused in a cell: a cell's output is a typed display fact the client renders, not bytes on stdout; use `show(text)` or `show(Diff(path, hunks))`; raw `ui.` methods remain
- **fl-195869 / naive_grep**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=1
  - runner/timeout (replen run): exceeded 420s timeout
- **fl-4249 / knowledge**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **fl-4249 / naive_db**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **fl-4249 / naive_grep**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **fl-43286 / knowledge**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **fl-43286 / naive_db**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **kb-callers-ext4-read-iter / naive_db**: success=True score=recall=1.0 precision=1.0 f1=1.0 failures=1
  - repl_cell/policy (repl): cell-2 error cell_error: PolicyError: permission.denied: `subprocess` is refused in a cell (process): the host owns the process group, so a command a cell starts is a command the kernel's teardown reaches; use `bash()`
- **syz-act-ctinfo-search / knowledge**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=1
  - repl_cell/policy (repl): cell-8 error cell_error: PolicyError: permission.denied: `print` is refused in a cell: a cell's output is a typed display fact the client renders, not bytes on stdout; use `show(text)` or `show(Diff(path, hunks))`; raw `ui.` methods remain
- **syz-act-ctinfo-search / naive_db**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **syz-act-ctinfo-search / naive_grep**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **syz-nft-tunnel-get-init / knowledge**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **syz-nft-tunnel-get-init / naive_db**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **syz-nft-tunnel-get-init / naive_grep**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **syz-udf-find-entry-oob / knowledge**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **syz-udf-find-entry-oob / naive_db**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=1
  - runner/timeout (replen run): exceeded 420s timeout
- **syz-udf-find-entry-oob / naive_grep**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
