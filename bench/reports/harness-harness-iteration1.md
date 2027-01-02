# Harness-level Linux 6.12 benchmark - harness-iteration1

Model: deepseek-v4.1-flash-1214, provider: refuseless, effort: max, max turns: 24, timeout: 360s

Workspace: /tmp/opencode/linux-kernel-bench (curated Linux 6.12 core kernel, 13,995 files, 13,177 C/H).

Sources: {"kbench": {"commit": "f89579adcb983a4554649cd4b5ed7974683aad14", "repo": "https://github.com/ajksunkang-aios/KBench"}, "kernel": "linux-6.12", "linuxflbench": {"commit": "de65c3958f264137835eb23cacf3591fb89fc09b", "repo": "https://github.com/FudanSELab/LinuxFLBench"}, "workspace": "/tmp/opencode/linux-kernel-bench"}

## Overall

| arm        |      success | mean tokens | tokens/success | mean calls | calls/success | mean turns | repl failures | inner tool failures | tasks any failure |
| ---------- | -----------: | ----------: | -------------: | ---------: | ------------: | ---------: | ------------: | ------------------: | ----------------: |
| knowledge  | 5/16 (31.2%) |    436269.0 |      1396060.8 |      21.25 |          68.0 |      19.88 |            43 |                   1 |             14/16 |
| naive_db   | 6/16 (37.5%) |   402068.75 |     1072183.33 |      20.12 |         53.67 |      20.56 |            46 |                   0 |             14/16 |
| naive_grep | 6/16 (37.5%) |    363895.0 |      970386.67 |      16.56 |         44.17 |      17.06 |            36 |                   0 |             11/16 |

Token cost is the harness weighted token spend (spent ... weighted tokens). Calls are repl cells; inner tool calls are tools._, ai._ and bash() occurrences in model code.

## Tool failure rates

| arm        | repl calls | repl failures | repl rate | inner tool calls | inner failures | inner rate | failure classes                                                                         |
| ---------- | ---------: | ------------: | --------: | ---------------: | -------------: | ---------: | --------------------------------------------------------------------------------------- |
| knowledge  |        340 |            43 |     12.7% |               64 |              1 |       1.6% | {"agent_argument": 1, "capability": 22, "cell_python": 9, "policy": 11, "repl_tool": 1} |
| naive_db   |        322 |            46 |     14.3% |               76 |              0 |       0.0% | {"capability": 25, "cell_python": 8, "policy": 13}                                      |
| naive_grep |        265 |            36 |     13.6% |                0 |              0 |       0.0% | {"capability": 31, "cell_python": 1, "policy": 4}                                       |

Failure layers are separate: repl_cell is a failed cell from tool_call.finished ok=false; repl_tool/harness_worker/index_environment are inner tools.\* failures from tools.lifecycle.jsonl; agent_argument is model misuse of a valid tool; bash nonzero exit with no matches is not counted as a tool failure.

## Per category

### call-chain

| arm        | success | mean tokens | tokens/success | mean calls | repl failures | inner failures |
| ---------- | ------: | ----------: | -------------: | ---------: | ------------: | -------------: |
| knowledge  |     3/4 |    234883.0 |      313177.33 |       17.0 |             5 |              0 |
| naive_db   |     4/4 |    250381.0 |       250381.0 |       18.5 |             8 |              0 |
| naive_grep |     3/4 |    125910.0 |       167880.0 |       13.5 |            10 |              0 |

### comprehension

| arm        | success | mean tokens | tokens/success | mean calls | repl failures | inner failures |
| ---------- | ------: | ----------: | -------------: | ---------: | ------------: | -------------: |
| knowledge  |     0/1 |    357444.0 |           None |       24.0 |             5 |              0 |
| naive_db   |     0/1 |    284236.0 |           None |       24.0 |             2 |              0 |
| naive_grep |     1/1 |    149568.0 |       149568.0 |       13.0 |             1 |              0 |

### crash-patch

| arm        | success | mean tokens | tokens/success | mean calls | repl failures | inner failures |
| ---------- | ------: | ----------: | -------------: | ---------: | ------------: | -------------: |
| knowledge  |     0/3 |   703614.67 |           None |       24.0 |             7 |              0 |
| naive_db   |     0/3 |   944434.67 |           None |       24.0 |            10 |              0 |
| naive_grep |     0/3 |    767504.0 |           None |       24.0 |            11 |              0 |

### fault-localization

| arm        | success | mean tokens | tokens/success | mean calls | repl failures | inner failures |
| ---------- | ------: | ----------: | -------------: | ---------: | ------------: | -------------: |
| knowledge  |     0/4 |    678007.0 |           None |      29.75 |            13 |              0 |
| naive_db   |     0/4 |    399143.0 |           None |       24.0 |            17 |              0 |
| naive_grep |     0/4 |    590322.0 |           None |       18.0 |             9 |              0 |

### retrieval

| arm        | success | mean tokens | tokens/success | mean calls | repl failures | inner failures |
| ---------- | ------: | ----------: | -------------: | ---------: | ------------: | -------------: |
| knowledge  |     2/4 |    215114.0 |       430228.0 |      14.25 |            13 |              1 |
| naive_db   |     2/4 |    179366.0 |       358732.0 |       14.0 |             9 |              0 |
| naive_grep |     2/4 |    126328.0 |       252656.0 |       13.5 |             5 |              0 |

## Per task

| task                      | category           | knowledge success/tokens/calls/fail | naive_db success/tokens/calls/fail | naive_grep success/tokens/calls/fail |
| ------------------------- | ------------------ | ----------------------------------- | ---------------------------------- | ------------------------------------ |
| chain-fork-exec           | call-chain         | PASS / 134000 / 15 / 1              | PASS / 259160 / 21 / 3             | PASS / 116104 / 15 / 0               |
| chain-open                | call-chain         | FAIL / 402052 / 24 / 2              | PASS / 240276 / 17 / 1             | PASS / 78000 / 7 / 3                 |
| chain-sched               | call-chain         | PASS / 211640 / 15 / 2              | PASS / 282192 / 20 / 3             | FAIL / 189268 / 24 / 5               |
| chain-socket-send         | call-chain         | PASS / 191840 / 14 / 0              | PASS / 219896 / 16 / 1             | PASS / 120268 / 8 / 2                |
| explain-vfs-read-ext4     | comprehension      | FAIL / 357444 / 24 / 5              | FAIL / 284236 / 24 / 2             | PASS / 149568 / 13 / 1               |
| fl-101521                 | fault-localization | FAIL / 444132 / 24 / 3              | FAIL / 317152 / 24 / 3             | FAIL / 1222108 / 24 / 0              |
| fl-195869                 | fault-localization | FAIL / 208768 / 24 / 5              | FAIL / 363132 / 24 / 4             | FAIL / 0 / 0 / 0                     |
| fl-4249                   | fault-localization | FAIL / 972732 / 24 / 2              | FAIL / 584456 / 24 / 6             | FAIL / 586156 / 24 / 7               |
| fl-43286                  | fault-localization | FAIL / 1086396 / 47 / 3             | FAIL / 331832 / 24 / 4             | FAIL / 553024 / 24 / 2               |
| kb-callers-ext4-read-iter | retrieval          | PASS / 196452 / 19 / 4              | PASS / 152732 / 12 / 0             | PASS / 196124 / 20 / 4               |
| kb-callers-vfs-read       | retrieval          | FAIL / 536852 / 24 / 7              | FAIL / 423756 / 24 / 4             | FAIL / 189756 / 15 / 0               |
| kb-struct-file-operations | retrieval          | FAIL / 13188 / 2 / 0                | FAIL / 91120 / 14 / 5              | FAIL / 34736 / 7 / 0                 |
| kb-symbol-vfs-read        | retrieval          | PASS / 113964 / 12 / 3              | PASS / 49856 / 6 / 0               | PASS / 84696 / 12 / 1                |
| syz-act-ctinfo-search     | crash-patch        | FAIL / 546408 / 24 / 3              | FAIL / 481108 / 24 / 4             | FAIL / 398992 / 24 / 4               |
| syz-nft-tunnel-get-init   | crash-patch        | FAIL / 812528 / 24 / 1              | FAIL / 855020 / 24 / 5             | FAIL / 1456432 / 24 / 4              |
| syz-udf-find-entry-oob    | crash-patch        | FAIL / 751908 / 24 / 3              | FAIL / 1497176 / 24 / 1            | FAIL / 447088 / 24 / 3               |

## Per-task failure detail

- **chain-fork-exec / knowledge**: success=True score=recall=1.0 precision=1.0 f1=1.0 failures=1
  - repl_cell/cell_python (repl): cell-9 error cell_error: AttributeError: 'dict' object has no attribute 'text'
- **chain-fork-exec / naive_db**: success=True score=recall=1.0 precision=1.0 f1=1.0 failures=3
  - repl_cell/cell_python (repl): cell-4 error cell_error: SyntaxError: invalid syntax (<cell>, line 3)
  - repl_cell/capability (repl): cell-5 error cell_error: CapabilityError: tool.invalid_argument: `value` is refused: it must be a string, not dict
  - repl_cell/policy (repl): cell-16 error cell_error: PolicyError: permission.denied: `subprocess` is refused in a cell (process): the host owns the process group, so a command a cell starts is a command the kernel's teardown reaches; use `bash()`
- **chain-open / knowledge**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=2
  - repl_cell/policy (repl): cell-2 error cell_error: PolicyError: permission.denied: `print` is refused in a cell: a cell's output is a typed display fact the client renders, not bytes on stdout; use `show(text)` or `show(Diff(path, hunks))`; raw `ui.` methods remain
  - repl_cell/cell_python (repl): cell-17 error cell_error: AttributeError: search
- **chain-open / naive_db**: success=True score=recall=1.0 precision=1.0 f1=1.0 failures=1
  - repl_cell/policy (repl): cell-11 error cell_error: PolicyError: permission.denied: `print` is refused in a cell: a cell's output is a typed display fact the client renders, not bytes on stdout; use `show(text)` or `show(Diff(path, hunks))`; raw `ui.` methods remain
- **chain-open / naive_grep**: success=True score=recall=1.0 precision=1.0 f1=1.0 failures=3
  - repl_cell/capability (repl): cell-2 error cell_error: CapabilityError: tool.invalid_argument: `value` is refused: it must be a string, not dict
  - repl_cell/capability (repl): cell-3 error cell_error: CapabilityError: tool.invalid_argument: `value` is refused: it must be a string, not type
  - repl_cell/capability (repl): cell-5 error cell_error: CapabilityError: tool.invalid_argument: `value` is refused: it must be a list of lines, not str
- **chain-sched / knowledge**: success=True score=recall=1.0 precision=1.0 f1=1.0 failures=2
  - repl_cell/capability (repl): cell-4 error cell_error: CapabilityError: tool.invalid_argument: `value` is refused: it must be a string, not dict
  - repl_cell/capability (repl): cell-13 error cell_error: CapabilityError: tool.invalid_argument: `search.grep` takes no argument `context`; it takes [pattern, path, glob, case_sensitive, max_matches]

ai.search.grep(pattern: str, path: str | None = None, glob: str | None

- **chain-sched / naive_db**: success=True score=recall=1.0 precision=1.0 f1=1.0 failures=3
  - repl_cell/capability (repl): cell-3 error cell_error: CapabilityError: tool.invalid_argument: `value` is refused: it must be a string, not list
  - repl_cell/cell_python (repl): cell-12 error cell_error: SyntaxError: invalid syntax (<cell>, line 5)
  - repl_cell/policy (repl): cell-16 error cell_error: PolicyError: permission.denied: `print` is refused in a cell: a cell's output is a typed display fact the client renders, not bytes on stdout; use `show(text)` or `show(Diff(path, hunks))`; raw `ui.` methods remain
- **chain-sched / naive_grep**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=5
  - repl_cell/capability (repl): cell-3 error cell_error: CapabilityError: tool.invalid_argument: `value` is refused: it must be a string, not type
  - repl_cell/policy (repl): cell-5 error cell_error: PolicyError: permission.denied: `builtins` is refused in a cell (introspection): the module the removed names would come back from; use the names a cell has are the ones it is given
  - repl_cell/capability (repl): cell-6 error cell_error: CapabilityError: tool.invalid_argument: this show is 19362 characters, past the 16384-character display cap; write the full text to an artifact and send ui.note with its path
  - repl_cell/capability (repl): cell-7 error cell_error: CapabilityError: tool.unknown: `bash` is not a capability this host declares
  - repl_cell/capability (repl): cell-16 error cell_error: CapabilityError: tool.invalid_argument: `value` is refused: it must be a string, not dict
- **chain-socket-send / naive_db**: success=True score=recall=1.0 precision=1.0 f1=1.0 failures=1
  - repl_cell/policy (repl): cell-9 error cell_error: PolicyError: permission.denied: `print` is refused in a cell: a cell's output is a typed display fact the client renders, not bytes on stdout; use `show(text)` or `show(Diff(path, hunks))`; raw `ui.` methods remain
- **chain-socket-send / naive_grep**: success=True score=recall=1.0 precision=1.0 f1=1.0 failures=2
  - repl_cell/cell_python (repl): cell-3 error cell_error: TypeError: can only concatenate str (not "dict") to str
  - repl_cell/capability (repl): cell-4 error cell_error: CapabilityError: tool.invalid_argument: `value` is refused: pass a string or a Diff, Table or Tree; other values need an explicit kind (json, log)
- **explain-vfs-read-ext4 / knowledge**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=5
  - repl_cell/capability (repl): cell-5 error cell_error: CapabilityError: tool.invalid_argument: `value` is refused: it must be a string, not dict
  - repl_cell/policy (repl): cell-7 error cell_error: PolicyError: permission.denied: `print` is refused in a cell: a cell's output is a typed display fact the client renders, not bytes on stdout; use `show(text)` or `show(Diff(path, hunks))`; raw `ui.` methods remain
  - repl_cell/cell_python (repl): cell-8 error cell_error: NameError: name 't' is not defined
  - repl_cell/capability (repl): cell-13 error cell_error: CapabilityError: tool.invalid_argument: `search.grep` takes no argument `paths`; it takes [pattern, path, glob, case_sensitive, max_matches]

ai.search.grep(pattern: str, path: str | None = None, glob: str | None =

- repl_cell/cell_python (repl): cell-16 error cell_error: AttributeError: symbol_search
- **explain-vfs-read-ext4 / naive_db**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=2
  - repl_cell/capability (repl): cell-11 error cell_error: CapabilityError: tool.invalid_argument: `value` is refused: it must be a string, not tuple
  - repl_cell/cell_python (repl): cell-24 error cell_error: TypeError: symbol_get() got an unexpected keyword argument 'symbol'
- **explain-vfs-read-ext4 / naive_grep**: success=True score=recall=1.0 precision=1.0 f1=1.0 failures=1
  - repl_cell/capability (repl): cell-2 error cell_error: CapabilityError: tool.invalid_argument: `value` is refused: pass a string or a Diff, Table or Tree; other values need an explicit kind (json, log)
- **fl-101521 / knowledge**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=3
  - repl_cell/capability (repl): cell-2 error cell_error: CapabilityError: tool.invalid_argument: `value` is refused: pass a string or a Diff, Table or Tree; other values need an explicit kind (json, log)
  - repl_cell/capability (repl): cell-3 error cell_error: CapabilityError: tool.invalid_argument: `value` is refused: it must be a string, not dict
  - repl_cell/cell_python (repl): cell-18 error cell_error: TypeError: string indices must be integers, not 'str'
- **fl-101521 / naive_db**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=3
  - repl_cell/capability (repl): cell-2 error cell_error: CapabilityError: tool.invalid_argument: `value` is refused: pass a string or a Diff, Table or Tree; other values need an explicit kind (json, log)
  - repl_cell/policy (repl): cell-9 error cell_error: PolicyError: permission.denied: `__dict__` is refused in a cell: `x.__dict__` is a namespace, and for a module it is every name the module holds - including the ones this package installed; use the attribute you wan
  - repl_cell/capability (repl): cell-18 error cell_error: CapabilityError: tool.invalid_argument: `limit` is refused: 70000 bytes is past the 4096-byte slice cap; read again at another offset for more
- **fl-101521 / naive_grep**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **fl-195869 / knowledge**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=5
  - repl_cell/policy (repl): cell-2 error cell_error: PolicyError: permission.denied: `pathlib` is refused in a cell (filesystem): every method on a `Path` opens, stats or walks; use `ai.fs`
  - repl_cell/capability (repl): cell-3 error cell_error: CapabilityError: tool.invalid_argument: `value` is refused: pass a string or a Diff, Table or Tree; other values need an explicit kind (json, log)
  - repl_cell/capability (repl): cell-4 error cell_error: CapabilityError: tool.invalid_argument: `value` is refused: it must be a string, not dict
  - repl_cell/capability (repl): cell-5 error cell_error: CapabilityError: tool.invalid_argument: `value` is refused: it must be a string, not list
  - repl_cell/policy (repl): cell-17 error cell_error: PolicyError: permission.denied: `print` is refused in a cell: a cell's output is a typed display fact the client renders, not bytes on stdout; use `show(text)` or `show(Diff(path, hunks))`; raw `ui.` methods remain
- **fl-195869 / naive_db**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=4
  - repl_cell/capability (repl): cell-2 error cell_error: CapabilityError: tool.invalid_argument: `value` is refused: it must be a string, not dict
  - repl_cell/capability (repl): cell-9 error cell_error: CapabilityError: tool.invalid_argument: `value` is refused: it must be a string, not dict
  - repl_cell/capability (repl): cell-15 error cell_error: CapabilityError: tool.invalid_argument: `limit` is refused: 6000 bytes is past the 4096-byte slice cap; read again at another offset for more
  - repl_cell/policy (repl): cell-18 error cell_error: PolicyError: permission.denied: `print` is refused in a cell: a cell's output is a typed display fact the client renders, not bytes on stdout; use `show(text)` or `show(Diff(path, hunks))`; raw `ui.` methods remain
- **fl-195869 / naive_grep**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **fl-4249 / knowledge**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=2
  - repl_cell/policy (repl): cell-8 error cell_error: PolicyError: permission.denied: `print` is refused in a cell: a cell's output is a typed display fact the client renders, not bytes on stdout; use `show(text)` or `show(Diff(path, hunks))`; raw `ui.` methods remain
  - repl_cell/cell_python (repl): cell-23 error cell_error: AttributeError: notes_for_symbol
- **fl-4249 / naive_db**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=6
  - repl_cell/capability (repl): cell-3 error cell_error: CapabilityError: tool.invalid_argument: `value` is refused: pass a string or a Diff, Table or Tree; other values need an explicit kind (json, log)
  - repl_cell/capability (repl): cell-4 error cell_error: CapabilityError: tool.invalid_argument: `value` is refused: it must be a list of lines, not dict
  - repl_cell/policy (repl): cell-5 error cell_error: PolicyError: permission.denied: `__future__` is refused in a cell: the cell language has an allowlist of pure standard modules and this one is not on it; use `ai` for anything that touches the world; a pure module y
  - repl_cell/cell_python (repl): cell-6 error cell_error: TypeError: '\_Ui' object is not callable
  - repl_cell/capability (repl): cell-9 error cell_error: CapabilityError: tool.invalid_argument: `value` is refused: it must be a list of lines, not str
  - repl_cell/policy (repl): cell-22 error cell_error: PolicyError: permission.denied: `print` is refused in a cell: a cell's output is a typed display fact the client renders, not bytes on stdout; use `show(text)` or `show(Diff(path, hunks))`; raw `ui.` methods remain
- **fl-4249 / naive_grep**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=7
  - repl_cell/capability (repl): cell-1 error cell_error: CapabilityError: tool.invalid_argument: `value` is refused: it must be a list of lines, not str
  - repl_cell/capability (repl): cell-3 error cell_error: CapabilityError: tool.invalid_argument: `value` is refused: it must be a list of lines, not str
  - repl_cell/policy (repl): cell-4 error cell_error: PolicyError: permission.denied: `print` is refused in a cell: a cell's output is a typed display fact the client renders, not bytes on stdout; use `show(text)` or `show(Diff(path, hunks))`; raw `ui.` methods remain
  - repl_cell/capability (repl): cell-7 error cell_error: CapabilityError: path.invalid: /tmp/opencode/knowledge-harness-bundles/workspaces/naive_grep/.replen/sessions/27426fd23fc0/out/5 is refused: it is a directory; use fs.list to enumerate it
  - repl_cell/capability (repl): cell-8 error cell_error: CapabilityError: path.outside_workspace: /tmp/o1.txt resolves outside the workspace root /tmp/opencode/knowledge-harness-bundles/workspaces/naive_grep; name a path inside the workspace
  - repl_cell/capability (repl): cell-10 error cell_error: CapabilityError: tool.invalid_argument: `value` is refused: pass a string or a Diff, Table or Tree; other values need an explicit kind (json, log)
- **fl-43286 / knowledge**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=3
  - repl_cell/capability (repl): cell-2 error cell_error: CapabilityError: tool.invalid_argument: `value` is refused: pass a string or a Diff, Table or Tree; other values need an explicit kind (json, log)
  - repl_cell/capability (repl): cell-3 error cell_error: CapabilityError: tool.invalid_argument: `value` is refused: pass a string or a Diff, Table or Tree; other values need an explicit kind (json, log)
  - repl_cell/capability (repl): cell-8 error cell_error: CapabilityError: tool.invalid_argument: `limit` is refused: 6000 bytes is past the 4096-byte slice cap; read again at another offset for more
- **fl-43286 / naive_db**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=4
  - repl_cell/cell_python (repl): cell-7 error cell_error: SyntaxError: invalid syntax (<cell>, line 1)
  - repl_cell/cell_python (repl): cell-10 error cell_error: SyntaxError: unmatched ']' (<cell>, line 2)
  - repl_cell/capability (repl): cell-11 error cell_error: CapabilityError: tool.invalid_argument: `limit` is refused: 5000 bytes is past the 4096-byte slice cap; read again at another offset for more
  - repl_cell/policy (repl): cell-17 error cell_error: PolicyError: permission.denied: `print` is refused in a cell: a cell's output is a typed display fact the client renders, not bytes on stdout; use `show(text)` or `show(Diff(path, hunks))`; raw `ui.` methods remain
- **fl-43286 / naive_grep**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=2
  - repl_cell/capability (repl): cell-4 error cell_error: CapabilityError: tool.invalid_argument: `value` is refused: it must be a string, not dict
  - repl_cell/policy (repl): cell-7 error cell_error: PolicyError: permission.denied: `BashHandle.stdout` is refused in a cell: a handle is nine names - four calls and five values - and not the object behind them: the module that builds it, the record it reads and the
- **kb-callers-ext4-read-iter / knowledge**: success=True score=recall=1.0 precision=1.0 f1=1.0 failures=4
  - repl_cell/capability (repl): cell-4 error cell_error: CapabilityError: tool.invalid_argument: `value` is refused: pass a string or a Diff, Table or Tree; other values need an explicit kind (json, log)
  - repl_cell/capability (repl): cell-6 error cell_error: CapabilityError: tool.invalid_argument: `value` is refused: it must be a string, not dict
  - repl_cell/cell_python (repl): cell-7 error cell_error: NameError: name 'display' is not defined
  - repl_cell/capability (repl): cell-15 error cell_error: CapabilityError: tool.invalid_argument: `limit` is refused: 100000 bytes is past the 4096-byte slice cap; read again at another offset for more
- **kb-callers-ext4-read-iter / naive_grep**: success=True score=recall=1.0 precision=1.0 f1=1.0 failures=4
  - repl_cell/capability (repl): cell-2 error cell_error: CapabilityError: tool.invalid_argument: `value` is refused: it must be a string, not int
  - repl_cell/capability (repl): cell-5 error cell_error: CapabilityError: tool.invalid_argument: this show is 19319 characters, past the 16384-character display cap; write the full text to an artifact and send ui.note with its path
  - repl_cell/capability (repl): cell-6 error cell_error: CapabilityError: tool.invalid_argument: `value` is refused: it must be a string, not list
  - repl_cell/capability (repl): cell-13 error cell_error: CapabilityError: tool.invalid_argument: `value` is refused: it must be a string, not dict
- **kb-callers-vfs-read / knowledge**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=7
  - repl_cell/cell_python (repl): cell-3 error cell_error: AttributeError: callers
  - repl_cell/capability (repl): cell-9 error cell_error: CapabilityError: tool.failed: this workspace has no index at /tmp/opencode/knowledge-harness-bundles/workspaces/knowledge/.replen/index/graph.db; it is derived and `replen-index` builds it
  - repl_cell/repl_tool (tools.knowledge.node): cell-14 error cell_error: ReplToolError: tools.knowledge.node: TypeError: node() got an unexpected keyword argument 'id'

usage: node(target_id: 'str', depth: 'int' = 0, budget_tokens: 'int' = 1200) -> 'dict[str, Any]'
Return target metadat

- repl_cell/policy (repl): cell-17 error cell_error: PolicyError: permission.denied: `inspect` is refused in a cell (introspection): it reads frames, code objects and signatures; use return the value as the cell's last expression
- repl_cell/policy (repl): cell-18 error cell_error: PolicyError: permission.denied: `print` is refused in a cell: a cell's output is a typed display fact the client renders, not bytes on stdout; use `show(text)` or `show(Diff(path, hunks))`; raw `ui.` methods remain
- repl_cell/policy (repl): cell-24 error cell_error: PolicyError: permission.denied: `__dict__` is refused in a cell: `x.__dict__` is a namespace, and for a module it is every name the module holds - including the ones this package installed; use the attribute you wa
- **kb-callers-vfs-read / naive_db**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=4
  - repl_cell/capability (repl): cell-6 error cell_error: CapabilityError: tool.failed: this workspace has no index at /tmp/opencode/knowledge-harness-bundles/workspaces/naive_db/.replen/index/graph.db; it is derived and `replen-index` builds it
  - repl_cell/capability (repl): cell-10 error cell_error: CapabilityError: tool.invalid_argument: `search.grep` takes no argument `fixed`; it takes [pattern, path, glob, case_sensitive, max_matches]

ai.search.grep(pattern: str, path: str | None = None, glob: str | None =

- repl_cell/capability (repl): cell-15 error cell_error: CapabilityError: tool.invalid_argument: `value.rows[0]` is refused: it must be a list, not dict
- repl_cell/cell_python (repl): cell-16 error cell_error: TypeError: Table.**init**() got an unexpected keyword argument 'columns'
- **kb-callers-vfs-read / naive_grep**: success=False score=recall=1.0 precision=0.6667 f1=0.8 failures=0
- **kb-struct-file-operations / knowledge**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **kb-struct-file-operations / naive_db**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=5
  - repl_cell/policy (repl): cell-4 error cell_error: PolicyError: permission.denied: `print` is refused in a cell: a cell's output is a typed display fact the client renders, not bytes on stdout; use `show(text)` or `show(Diff(path, hunks))`; raw `ui.` methods remain
  - repl_cell/capability (repl): cell-5 error cell_error: CapabilityError: tool.invalid_argument: `value` is refused: it must not be empty
  - repl_cell/capability (repl): cell-6 error cell_error: CapabilityError: tool.invalid_argument: `value` is refused: pass a string or a Diff, Table or Tree; other values need an explicit kind (json, log)
  - repl_cell/capability (repl): cell-9 error cell_error: CapabilityError: tool.unknown: `fs.grep` is not a capability this host declares; it declares [capability.describe, capability.list, error.catalog, fs.edit, fs.list, fs.multi_edit, fs.read, fs.remove, fs.stat, fs.wri
  - repl_cell/capability (repl): cell-11 error cell_error: CapabilityError: tool.invalid_argument: `pattern` is refused: `struct file_operations {` is not a regular expression: regex parse error:
    (?:struct file_operations {)
    ^
    error: repe
- **kb-struct-file-operations / naive_grep**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=0
- **kb-symbol-vfs-read / knowledge**: success=True score=recall=1.0 precision=1.0 f1=1.0 failures=3
  - repl_cell/policy (repl): cell-4 error cell_error: PolicyError: permission.denied: `print` is refused in a cell: a cell's output is a typed display fact the client renders, not bytes on stdout; use `show(text)` or `show(Diff(path, hunks))`; raw `ui.` methods remain
  - repl_cell/capability (repl): cell-7 error cell_error: CapabilityError: tool.invalid_argument: `value` is refused: it must be a string, not dict
  - repl_cell/capability (repl): cell-10 error cell_error: CapabilityError: tool.invalid_argument: `limit` is refused: 1000000 bytes is past the 4096-byte slice cap; read again at another offset for more
- **kb-symbol-vfs-read / naive_grep**: success=True score=recall=1.0 precision=1.0 f1=1.0 failures=1
  - repl_cell/capability (repl): cell-4 error cell_error: CapabilityError: tool.invalid_argument: `value` is refused: pass a string or a Diff, Table or Tree; other values need an explicit kind (json, log)
- **syz-act-ctinfo-search / knowledge**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=3
  - repl_cell/cell_python (repl): cell-5 error cell_error: TypeError: show() got an unexpected keyword argument 'label'
  - repl_cell/capability (repl): cell-6 error cell_error: CapabilityError: tool.invalid_argument: `value` is refused: it must not be empty
  - repl_cell/capability (repl): cell-8 error cell_error: CapabilityError: tool.invalid_argument: `value` is refused: it must not be empty
- **syz-act-ctinfo-search / naive_db**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=4
  - repl_cell/capability (repl): cell-5 error cell_error: CapabilityError: tool.invalid_argument: `value` is refused: it must be a list of lines, not str
  - repl_cell/policy (repl): cell-8 error cell_error: PolicyError: permission.denied: `print` is refused in a cell: a cell's output is a typed display fact the client renders, not bytes on stdout; use `show(text)` or `show(Diff(path, hunks))`; raw `ui.` methods remain
  - repl_cell/capability (repl): cell-9 error cell_error: CapabilityError: tool.invalid_argument: `limit` is refused: 100000 bytes is past the 4096-byte slice cap; read again at another offset for more
  - repl_cell/policy (repl): cell-13 error cell_error: PolicyError: permission.denied: `print` is refused in a cell: a cell's output is a typed display fact the client renders, not bytes on stdout; use `show(text)` or `show(Diff(path, hunks))`; raw `ui.` methods remain
- **syz-act-ctinfo-search / naive_grep**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=4
  - repl_cell/capability (repl): cell-2 error cell_error: CapabilityError: tool.invalid_argument: `value` is refused: it must be a string, not dict
  - repl_cell/capability (repl): cell-4 error cell_error: CapabilityError: tool.invalid_argument: `value` is refused: pass a string or a Diff, Table or Tree; other values need an explicit kind (json, log)
  - repl_cell/capability (repl): cell-6 error cell_error: CapabilityError: tool.invalid_argument: this show is 22996 characters, past the 16384-character display cap; write the full text to an artifact and send ui.note with its path
  - repl_cell/capability (repl): cell-11 error cell_error: CapabilityError: tool.invalid_argument: `value` is refused: it must not be empty
- **syz-nft-tunnel-get-init / knowledge**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=1
  - repl_cell/policy (repl): cell-15 error cell_error: PolicyError: permission.denied: `print` is refused in a cell: a cell's output is a typed display fact the client renders, not bytes on stdout; use `show(text)` or `show(Diff(path, hunks))`; raw `ui.` methods remain
- **syz-nft-tunnel-get-init / naive_db**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=5
  - repl_cell/policy (repl): cell-2 error cell_error: PolicyError: permission.denied: `print` is refused in a cell: a cell's output is a typed display fact the client renders, not bytes on stdout; use `show(text)` or `show(Diff(path, hunks))`; raw `ui.` methods remain
  - repl_cell/capability (repl): cell-3 error cell_error: CapabilityError: tool.invalid_argument: `value` is refused: it must be a string, not dict
  - repl_cell/capability (repl): cell-10 error cell_error: CapabilityError: tool.invalid_argument: `limit` is refused: 8000 bytes is past the 4096-byte slice cap; read again at another offset for more
  - repl_cell/capability (repl): cell-20 error cell_error: CapabilityError: path.not_found: .git does not exist under the workspace root
  - repl_cell/capability (repl): cell-22 error cell_error: CapabilityError: tool.invalid_argument: `search.grep` takes no argument `root`; it takes [pattern, path, glob, case_sensitive, max_matches]

ai.search.grep(pattern: str, path: str | None = None, glob: str | None =

- **syz-nft-tunnel-get-init / naive_grep**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=4
  - repl_cell/policy (repl): cell-2 error cell_error: PolicyError: permission.denied: `subprocess` is refused in a cell (process): the host owns the process group, so a command a cell starts is a command the kernel's teardown reaches; use `bash()`
  - repl_cell/capability (repl): cell-3 error cell_error: CapabilityError: tool.invalid_argument: `value` is refused: it must be a string, not type
  - repl_cell/capability (repl): cell-6 error cell_error: CapabilityError: tool.invalid_argument: `value` is refused: it must not be empty
  - repl_cell/capability (repl): cell-17 error cell_error: CapabilityError: tool.invalid_argument: this show is 18991 characters, past the 16384-character display cap; write the full text to an artifact and send ui.note with its path
- **syz-udf-find-entry-oob / knowledge**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=3
  - repl_cell/policy (repl): cell-2 error cell_error: PolicyError: permission.denied: `print` is refused in a cell: a cell's output is a typed display fact the client renders, not bytes on stdout; use `show(text)` or `show(Diff(path, hunks))`; raw `ui.` methods remain
  - repl_cell/capability (repl): cell-3 error cell_error: CapabilityError: tool.invalid_argument: `value` is refused: pass a string or a Diff, Table or Tree; other values need an explicit kind (json, log)
  - repl_cell/capability (repl): cell-9 error cell_error: CapabilityError: tool.invalid_argument: `limit` is refused: 8000 bytes is past the 4096-byte slice cap; read again at another offset for more
- **syz-udf-find-entry-oob / naive_db**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=1
  - repl_cell/cell_python (repl): cell-6 error cell_error: TypeError: show() got an unexpected keyword argument 'label'
- **syz-udf-find-entry-oob / naive_grep**: success=False score=recall=0.0 precision=0.0 f1=0.0 failures=3
  - repl_cell/capability (repl): cell-3 error cell_error: CapabilityError: tool.invalid_argument: `value` is refused: it must be a string, not dict
  - repl_cell/capability (repl): cell-4 error cell_error: CapabilityError: tool.invalid_argument: this show is 18948 characters, past the 16384-character display cap; write the full text to an artifact and send ui.note with its path
  - repl_cell/capability (repl): cell-8 error cell_error: CapabilityError: path.invalid: /tmp/opencode/knowledge-harness-bundles/workspaces/naive_grep/.replen/sessions/ddf1295728ca/out/7 is refused: it is a directory; use fs.list to enumerate it
