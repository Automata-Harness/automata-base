# Harness capability suite - capability-live-1

Model: deepseek-v4.1-flash, provider: opencode, live OpenCode credential, Python-only canonical tools (no shell).

Overall success: **13/13 (100.0%)**

| task                     | category  | source                                                    | result | exit | seconds |
| ------------------------ | --------- | --------------------------------------------------------- | ------ | ---: | ------: |
| fs-read                  | fs        | Terminal-Bench 2.1 task idiom (file inspection)           | PASS   |    0 |    7.02 |
| fs-edit                  | fs        | Terminal-Bench 2.1 task idiom (text edit)                 | PASS   |    0 |    7.27 |
| fs-write                 | fs        | mcp-bench tool-use idiom (file create)                    | PASS   |    0 |    4.18 |
| fs-move-delete           | fs        | Terminal-Bench 2.1 task idiom (file move/delete)          | PASS   |    0 |    8.11 |
| git-inspect              | git       | mcp-vs-cli-bench repository operations                    | PASS   |    0 |    8.78 |
| git-commit               | git       | mcp-vs-cli-bench repository operations                    | PASS   |    0 |    4.93 |
| knowledge-repl-autobuild | knowledge | KBench retrieval task idiom                               | PASS   |    0 |     4.9 |
| ai-knowledge-autobuild   | knowledge | LinuxFLBench fault-localization task idiom                | PASS   |    0 |     3.3 |
| workspace-info           | workspace | KBench workspace orientation idiom                        | PASS   |    0 |    3.52 |
| todo-flow                | todo      | OpenMCP key-step progress idiom                           | PASS   |    0 |    8.28 |
| terminal-process         | terminal  | Terminal-Bench 2.1 task idiom (single process, argv only) | PASS   |    0 |    10.6 |
| terminal-python          | terminal  | Terminal-Bench 2.1 task idiom (Python execution)          | PASS   |    0 |    5.18 |
| mcp-call                 | mcp       | OpenMCP / mcp-vs-cli-bench MCP tool call                  | PASS   |    0 |     3.7 |

## Coverage

{'tool_surfaces': ['fs', 'git', 'knowledge', 'mcp', 'terminal', 'todo', 'workspace'], 'mcp': 'demo stdio MCP server mounted and called', 'plugins': 'Go plugin repos tested by go test (goal/todo/ui-panels)', 'shell': 'disallowed; direct argv only'}

## Raw outputs

### fs-read (PASS)

```text
stop     stop.answer
turns    3
tokens   input 30207 output 587 reasoning 450 cache_read 19456
spent    69504 weighted tokens
cells    2
attempts 2
  cell-1 ok 'FS_READ_7Q2\nsecond line\ndirty line'
  cell-2 ok 'FS_READ_7Q2'
calls    2 ok, 0 failed
events   25 in /tmp/opencode/capability-live/.replen/sessions/7b87b2179462/events.sqlite
allow    model.call:*
allow    net.http:http://127.0.0.1:35519/v1
allow    fs.read:**
allow    fs.list:**
allow    fs.write:**
allow    fs.edit:**
allow    fs.delete:**
allow    fs.move:**
allow    git.read:**
allow    git.write:**
allow    proc.exec:**
allow    knowledge.read:**
allow    knowledge.write:**
allow    vault.read:**
allow    mcp.call:**
allow    mcp.call:demo/uppercase
allow    mcp.call:demo/*
allow    tool.call:**
allow    plugin.call:**
said     FS_READ_7Q2
```

### fs-edit (PASS)

````text
stop     stop.answer
turns    2
tokens   input 20260 output 819 reasoning 733 cache_read 19200
spent    33268 weighted tokens
cells    1
attempts 1
  cell-1 ok 'alpha new beta\n'
calls    1 ok, 0 failed
events   17 in /tmp/opencode/capability-live/.replen/sessions/a8a7253d393f/events.sqlite
allow    model.call:*
allow    net.http:http://127.0.0.1:35519/v1
allow    fs.read:**
allow    fs.list:**
allow    fs.write:**
allow    fs.edit:**
allow    fs.delete:**
allow    fs.move:**
allow    git.read:**
allow    git.write:**
allow    proc.exec:**
allow    knowledge.read:**
allow    knowledge.write:**
allow    vault.read:**
allow    mcp.call:**
allow    mcp.call:demo/uppercase
allow    mcp.call:demo/*
allow    tool.call:**
allow    plugin.call:**
said     ```
said     alpha new beta
said     ```
````

### fs-write (PASS)

```text
stop     stop.answer
turns    3
tokens   input 29799 output 114 reasoning 10 cache_read 28928
spent    33780 weighted tokens
cells    2
attempts 2
  cell-1 ok {'bytes': 11, 'created': True, 'formatted': False, 'hash': '89be8f1b44e47f3872db58903a4e537f0ac090bd299f7ea59a50b633e37fe7a4', 'path': 'written.txt', 'reason': 'no formatter is declared for extension `txt`; `fmt.list` names the ones that are'}
  cell-2 ok 'WRITE_OK_55'
calls    2 ok, 0 failed
events   25 in /tmp/opencode/capability-live/.replen/sessions/2b681a14d528/events.sqlite
allow    model.call:*
allow    net.http:http://127.0.0.1:35519/v1
allow    fs.read:**
allow    fs.list:**
allow    fs.write:**
allow    fs.edit:**
allow    fs.delete:**
allow    fs.move:**
allow    git.read:**
allow    git.write:**
allow    proc.exec:**
allow    knowledge.read:**
allow    knowledge.write:**
allow    vault.read:**
allow    mcp.call:**
allow    mcp.call:demo/uppercase
allow    mcp.call:demo/*
allow    tool.call:**
allow    plugin.call:**
said     done
```

### fs-move-delete (PASS)

```text
stop     stop.answer
turns    3
tokens   input 30578 output 679 reasoning 493 cache_read 29696
spent    41372 weighted tokens
cells    2
attempts 2
  cell-1 ok 'moved'
  cell-2 ok 'moved'
calls    2 ok, 0 failed
events   25 in /tmp/opencode/capability-live/.replen/sessions/fd39221c34ed/events.sqlite
allow    model.call:*
allow    net.http:http://127.0.0.1:35519/v1
allow    fs.read:**
allow    fs.list:**
allow    fs.write:**
allow    fs.edit:**
allow    fs.delete:**
allow    fs.move:**
allow    git.read:**
allow    git.write:**
allow    proc.exec:**
allow    knowledge.read:**
allow    knowledge.write:**
allow    vault.read:**
allow    mcp.call:**
allow    mcp.call:demo/uppercase
allow    mcp.call:demo/*
allow    tool.call:**
allow    plugin.call:**
said     moved
```

### git-inspect (PASS)

```text
ked', 'index': None, 'worktree': None}, {'path': '.replen/sessions/7b87b2179462/out/2/stderr.txt', 'kind': 'untracked', 'index': None, 'worktree': None}, {'path': '.replen/sessions/7b87b2179462/out/2/stdout.txt', 'kind': 'untracked', 'index': None, 'worktree': None}, {'path': '.replen/sessions/7b87b2179462/run.lock', 'kind': 'untracked', 'index': None, 'worktree': None}, {'path': '.replen/sessions/7b87b2179462/tools.lifecycle.jsonl', 'kind': 'untracked', 'index': None, 'worktree': None}, {'path': '.replen/sessions/a8a7253d393f/events.sqlite', 'kind': 'untracked', 'index': None, 'worktree': None}, {'path': '.replen/sessions/a8a7253d393f/http/run_01maqk0qfd13y17jg000000000/body-0.bin', 'kind': 'untracked', 'index': None, 'worktree': None}, {'path': '.replen/sessions/a8a7253d393f/http/run_01maqk0qfd13y17jg000000000/body-1.bin', 'kind': 'untracked', 'index': None, 'worktree': None}, {'path': '.replen/sessions/a8a7253d393f/kernel.stderr.log', 'kind': 'untracked', 'index': None, 'worktree': None}, {'path': '.replen/sessions/a8a7253d393f/namespace.snap', 'kind': 'untracked', 'index': None, 'worktree': None}, {'path': '.replen/sessions/a8a7253d393f/out/1/stderr.txt', 'kind': 'untracked', 'index': None, 'worktree': None}, {'path': '.replen/sessions/a8a7253d393f/out/1/stdout.txt', 'kind': 'untracked', 'index': None, 'worktree': None}, {'path': '.replen/sessions/a8a7253d393f/run.lock', 'kind': 'untracked', 'index': None, 'worktree': None}, {'path': '.replen/sessions/a8a7253d393f/tools.lifecycle.jsonl', 'kind': 'untracked', 'index': None, 'worktree': None}, {'path': '.replen/sessions/d686ff33af94/http/run_01maqk1ajw9qn1whr000000000/body-0.bin', 'kind': 'untracked', 'index': None, 'worktree': None}, {'path': '.replen/sessions/d686ff33af94/kernel.stderr.log', 'kind': 'untracked', 'index': None, 'worktree': None}, {'path': '.replen/sessions/d686ff33af94/out/1/stderr.txt', 'kind': 'untracked', 'index': None, 'worktree': None}, {'path': '.replen/sessions/d686ff33af94/out/1/stdout.txt', 'kind': 'untracked', 'index': None, 'worktree': None}, {'path': '.replen/sessions/d686ff33af94/run.lock', 'kind': 'untracked', 'index': None, 'worktree': None}, {'path': '.replen/sessions/d686ff33af94/tools.lifecycle.jsonl', 'kind': 'untracked', 'index': None, 'worktree': None}, {'path': '.replen/sessions/fd39221c34ed/events.sqlite', 'kind': 'untracked', 'index': None, 'worktree': None}, {'path': '.replen/sessions/fd39221c34ed/http/run_01maqk12nbyyda990000000000/body-0.bin', 'kind': 'untracked', 'index': None, 'worktree': None}, {'path': '.replen/sessions/fd39221c34ed/http/run_01maqk12nbyyda990000000000/body-1.bin', 'kind': 'untracked', 'index': None, 'worktree': None}, {'path': '.replen/sessions/fd39221c34ed/http/run_01maqk12nbyyda990000000000/body-2.bin', 'kind': 'untracked', 'index': None, 'worktree': None}, {'path': '.replen/sessions/fd39221c34ed/kernel.stderr.log', 'kind': 'untracked', 'index': None, 'worktree': None}, {'path': '.replen/sessions/fd39221c34ed/namespace.snap', 'kind': 'untracked', 'index': None, 'worktree': None}, {'path': '.replen/sessions/fd39221c34ed/out/1/stderr.txt', 'kind': 'untracked', 'index': None, 'worktree': None}, {'path': '.replen/sessions/fd39221c34ed/out/1/stdout.txt', 'kind': 'untracked', 'index': None, 'worktree': None}, {'path': '.replen/sessions/fd39221c34ed/out/2/stderr.txt', 'kind': 'untracked', 'index': None, 'worktree': None}, {'path': '.replen/sessions/fd39221c34ed/out/2/stdout.txt', 'kind': 'untracked', 'index': None, 'worktree': None}, {'path': '.replen/sessions/fd39221c34ed/run.lock', 'kind': 'untracked', 'index': None, 'worktree': None}, {'path': '.replen/sessions/fd39221c34ed/tools.lifecycle.jsonl', 'kind': 'untracked', 'index': None, 'worktree': None}, {'path': '.replen/workspace.toml', 'kind': 'untracked', 'index': None, 'worktree': None}, {'path': 'mcp_demo.py', 'kind': 'untracked', 'index': None, 'worktree': None}, {'path': 'moved.txt', 'kind': 'untracked', 'index': None, 'worktree': None}, {'path': 'note.txt', 'kind': 'untracked', 'index': None, 'worktree': None}, {'path': 'src/sample.py', 'kind': 'untracked', 'index': None, 'worktree': None}, {'path': 'written.txt', 'kind': 'untracked', 'index': None, 'worktree': None}], 'clean': False, 'truncated': False, 'dropped': 0}, {'path': '.', 'rev': 'HEAD', 'commits': [{'id': '86072f9bd30497804704e89cb38cf73a8c8a4d18', 'short_id': '86072f9', 'summary': 'second token', 'author': 'Capability Test', 'email': 'cap@example.invalid', 'committed_at': 1798235505, 'parents': ['676cac98a108c46045bdc655b424dd1a7468a650']}, {'id': '676cac98a108c46045bdc655b424dd1a7468a650', 'short_id': '676cac9', 'summary': 'initial token', 'author': 'Capability Test', 'email': 'cap@example.invalid', 'committed_at': 1798235505, 'parents': []}], 'truncated': False, 'dropped': 0}, {'path': '.', 'from_rev': None, 'to_rev': None, 'staged': False, 'entries': [{'path': 'README.md', 'additions': 1, 'deletions': 0, 'binary': False}], 'patch': 'diff --git a/README.md b/README.md\nindex 764fc69..473384f 100644\n--- a/README.md\n+++ b/README.md\n@@ -1,3 +1,4 @@\n # Capability demo\n TOKEN: FS_READ_7Q2\n second line\n+dirty line\n', 'truncated': False, 'total_chars': 177})
  cell-2 ok {'latest_commit_subject': 'second token', 'modified_path': 'README.md'}
calls    2 ok, 0 failed
events   25 in /tmp/opencode/capability-live/.replen/sessions/d686ff33af94/events.sqlite
allow    model.call:*
allow    net.http:http://127.0.0.1:35519/v1
allow    fs.read:**
allow    fs.list:**
allow    fs.write:**
allow    fs.edit:**
allow    fs.delete:**
allow    fs.move:**
allow    git.read:**
allow    git.write:**
allow    proc.exec:**
allow    knowledge.read:**
allow    knowledge.write:**
allow    vault.read:**
allow    mcp.call:**
allow    mcp.call:demo/uppercase
allow    mcp.call:demo/*
allow    tool.call:**
allow    plugin.call:**
said     Latest commit subject: **second token**
said     Modified path: **README.md**
```

### git-commit (PASS)

```text
stop     stop.answer
turns    2
tokens   input 19988 output 411 reasoning 246 cache_read 19200
spent    27284 weighted tokens
cells    1
attempts 1
  cell-1 ok '511ee0139e6015cd563c998f502c6f859f43571f'
calls    1 ok, 0 failed
events   17 in /tmp/opencode/capability-live/.replen/sessions/7b5259e5940d/events.sqlite
allow    model.call:*
allow    net.http:http://127.0.0.1:35519/v1
allow    fs.read:**
allow    fs.list:**
allow    fs.write:**
allow    fs.edit:**
allow    fs.delete:**
allow    fs.move:**
allow    git.read:**
allow    git.write:**
allow    proc.exec:**
allow    knowledge.read:**
allow    knowledge.write:**
allow    vault.read:**
allow    mcp.call:**
allow    mcp.call:demo/uppercase
allow    mcp.call:demo/*
allow    tool.call:**
allow    plugin.call:**
said     `511ee0139e6015cd563c998f502c6f859f43571f`
```

### knowledge-repl-autobuild (PASS)

```text
stop     stop.answer
turns    3
tokens   input 30379 output 232 reasoning 108 cache_read 29440
spent    35980 weighted tokens
cells    2
attempts 2
  cell-1 ok {'results': [{'target': {'id': 'symbol:src/sample.py:1:needle_symbol', 'kind': 'symbol', 'path': 'src/sample.py', 'range': [1, 2], 'name': 'needle_symbol'}, 'match': {'kind': 'exact_symbol'}, 'closeness': 0.9676, 'confidence': 'high', 'suggested_action': 'answer', 'brief': 'needle_symbol'}, {'target': {'id': 'file:src/sample.py', 'kind': 'file', 'path': 'src/sample.py', 'range': [1, 2]}, 'match': {'kind': 'identifier_mentioned'}, 'closeness': 0.0597, 'confidence': 'none', 'suggested_action': 'abstain'}], 'suggested_action': 'answer', 'guidance': 'answer now: results[0] is needle_symbol at src/sample.py:1; do not verify with bash', 'answers': [{'name': 'needle_symbol', 'path': 'src/sample.py', 'range': [1, 2]}], 'score_gap': 0.9079, 'score_gap_k': 0.9079, 'aspect_results': None, 'matched': 2, 'truncated': False}
  cell-2 ok 'src/sample.py'
calls    2 ok, 0 failed
events   25 in /tmp/opencode/capability-live/.replen/sessions/abfa3a7410b6/events.sqlite
allow    model.call:*
allow    net.http:http://127.0.0.1:35519/v1
allow    fs.read:**
allow    fs.list:**
allow    fs.write:**
allow    fs.edit:**
allow    fs.delete:**
allow    fs.move:**
allow    git.read:**
allow    git.write:**
allow    proc.exec:**
allow    knowledge.read:**
allow    knowledge.write:**
allow    vault.read:**
allow    mcp.call:**
allow    mcp.call:demo/uppercase
allow    mcp.call:demo/*
allow    tool.call:**
allow    plugin.call:**
said     The symbol is at `src/sample.py`.
said     `needle_symbol` is at `src/sample.py`.
```

### ai-knowledge-autobuild (PASS)

```text
stop     stop.answer
turns    2
tokens   input 19847 output 153 reasoning 7 cache_read 19200
spent    23624 weighted tokens
cells    1
attempts 1
  cell-1 ok {'envelope': {'budget': 1600, 'budget_too_small': False, 'capped': False, 'minimum': None, 'returned': 1, 'total': 1, 'truncated': False, 'used': 68}, 'items': [{'confidence': 'heuristic', 'human_key': 'needle_symbol', 'id': 'demo:src/sample.py#needle_symbol', 'key': 'src/sample.py#needle_symbol', 'kind': 'function', 'project': 'demo', 'provenance': 'tree-sitter', 'signature': 'def needle_symbol(value)', 'site': {'file': 'src/sample.py', 'line': 0}}], 'source': {'derived': True, 'graph': '/tmp/opencode/capability-live/.replen/index/graph.db'}}
calls    1 ok, 0 failed
events   17 in /tmp/opencode/capability-live/.replen/sessions/6fcb2e205455/events.sqlite
allow    model.call:*
allow    net.http:http://127.0.0.1:35519/v1
allow    fs.read:**
allow    fs.list:**
allow    fs.write:**
allow    fs.edit:**
allow    fs.delete:**
allow    fs.move:**
allow    git.read:**
allow    git.write:**
allow    proc.exec:**
allow    knowledge.read:**
allow    knowledge.write:**
allow    vault.read:**
allow    mcp.call:**
allow    mcp.call:demo/uppercase
allow    mcp.call:demo/*
allow    tool.call:**
allow    plugin.call:**
said     I'll search for the symbol; the first call will build the knowledge graph.
said     The knowledge graph was built on the first call, and the search found one match:
said
said     - **project:** `demo`
said     - **key:** `src/sample.py#needle_symbol`
said
said     (Full pointer id `demo:src/sample.py#needle_symbol`, a `function` with signature `def needle_symbol(value)`, confidence `heuristic` from tree-sitter.)
```

### workspace-info (PASS)

```text
stop     stop.answer
turns    2
tokens   input 19804 output 192 reasoning 79 cache_read 19200
spent    23920 weighted tokens
cells    1
attempts 1
  cell-1 ok {'project_id': 'demo', 'workspace_relative_path': 'src/sample.py', 'info': {'root': '/tmp/opencode/capability-live', 'marker': {'path': '.replen', 'exists': True}, 'vault': {'path': '.replen/vault', 'folders': {'public': False, 'internal': False, '_meta': False}}, 'registry': {'path': '.replen/projects.toml', 'exists': True, 'fragments': '.replen/projects', 'valid': True, 'project_count': 1, 'error': None}}}
calls    1 ok, 0 failed
events   17 in /tmp/opencode/capability-live/.replen/sessions/4ac8329a33e4/events.sqlite
allow    model.call:*
allow    net.http:http://127.0.0.1:35519/v1
allow    fs.read:**
allow    fs.list:**
allow    fs.write:**
allow    fs.edit:**
allow    fs.delete:**
allow    fs.move:**
allow    git.read:**
allow    git.write:**
allow    proc.exec:**
allow    knowledge.read:**
allow    knowledge.write:**
allow    vault.read:**
allow    mcp.call:**
allow    mcp.call:demo/uppercase
allow    mcp.call:demo/*
allow    tool.call:**
allow    plugin.call:**
said     - Project id: `demo`
said     - Resolved workspace-relative path: `src/sample.py`
```

### todo-flow (PASS)

```text
stop     stop.answer
turns    3
tokens   input 31268 output 882 reasoning 612 cache_read 30208
spent    45032 weighted tokens
cells    2
attempts 2
  cell-1 ok {'item_id': 't1', 'started': {'blocked_reason': None, 'checks': [], 'depends_on': [], 'description': '', 'frozen': True, 'judgement': None, 'kind': 'test', 'parent': None, 'results': {}, 'revision': 1, 'skills': [], 'status': 'active', 'title': 'capability todo', 'validated_by': None, 'id': 't1', 'active': True, 'ready': False, 'blocked_by': []}, 'completed': {'blocked_reason': None, 'checks': [], 'depends_on': [], 'description': '', 'frozen': True, 'judgement': {'rationale': 'done', 'revision': 1}, 'kind': 'test', 'parent': None, 'results': {}, 'revision': 1, 'skills': [], 'status': 'done', 'title': 'capability todo', 'validated_by': 'model', 'id': 't1', 'active': False, 'ready': False, 'blocked_by': []}}
  cell-2 ok {'item_id': 't1', 'final_status': 'done'}
calls    2 ok, 0 failed
events   25 in /tmp/opencode/capability-live/.replen/sessions/c8de7a322dff/events.sqlite
allow    model.call:*
allow    net.http:http://127.0.0.1:35519/v1
allow    fs.read:**
allow    fs.list:**
allow    fs.write:**
allow    fs.edit:**
allow    fs.delete:**
allow    fs.move:**
allow    git.read:**
allow    git.write:**
allow    proc.exec:**
allow    knowledge.read:**
allow    knowledge.write:**
allow    vault.read:**
allow    mcp.call:**
allow    mcp.call:demo/uppercase
allow    mcp.call:demo/*
allow    tool.call:**
allow    plugin.call:**
said     Completed the todo flow with no failures.
said
said     - `add_item` created item `t1` (title "capability todo", kind `test`)
said     - `start_item('t1')` moved it to `active`
said     - `complete_item('t1', judgement='done')` validated it (`validated_by: "model"`, no checks)
said
said     Result: `{'item_id': 't1', 'final_status': 'done'}`
```

### terminal-process (PASS)

```text
stop     stop.answer
turns    3
tokens   input 31745 output 1046 reasoning 935 cache_read 29952
spent    49676 weighted tokens
cells    2
attempts 2
  cell-1 ok {'id': 'proc', 'kind': 'program', 'state': 'exited', 'run_state': 'ok', 'exit_code': 0, 'timed_out': False, 'argv': ['/bin/echo', 'PROC_OK_42'], 'stdout': 'PROC_OK_42\n', 'stderr': '', 'runs': [{'argv': ['/bin/echo', 'PROC_OK_42'], 'exit_code': 0, 'program': '/bin/echo', 'resolved': '/usr/bin/echo', 'stderr': '', 'stdout': 'PROC_OK_42\n', 'timed_out': False}], 'events': [], 'tools_executed': []}
  cell-2 ok 'PROC_OK_42\n'
calls    2 ok, 0 failed
events   25 in /tmp/opencode/capability-live/.replen/sessions/1ade53105d95/events.sqlite
allow    model.call:*
allow    net.http:http://127.0.0.1:35519/v1
allow    fs.read:**
allow    fs.list:**
allow    fs.write:**
allow    fs.edit:**
allow    fs.delete:**
allow    fs.move:**
allow    git.read:**
allow    git.write:**
allow    proc.exec:**
allow    knowledge.read:**
allow    knowledge.write:**
allow    vault.read:**
allow    mcp.call:**
allow    mcp.call:demo/uppercase
allow    mcp.call:demo/*
allow    tool.call:**
allow    plugin.call:**
said     PROC_OK_42
```

### terminal-python (PASS)

```text
stop     stop.answer
turns    3
tokens   input 29971 output 313 reasoning 210 cache_read 29184
spent    36088 weighted tokens
cells    2
attempts 2
  cell-1 ok {'id': 'main', 'state': 'idle', 'run_state': 'ok', 'stdout': '', 'last_expression': '42', 'exception': None}
  cell-2 ok '42'
calls    2 ok, 0 failed
events   25 in /tmp/opencode/capability-live/.replen/sessions/b201ab18436f/events.sqlite
allow    model.call:*
allow    net.http:http://127.0.0.1:35519/v1
allow    fs.read:**
allow    fs.list:**
allow    fs.write:**
allow    fs.edit:**
allow    fs.delete:**
allow    fs.move:**
allow    git.read:**
allow    git.write:**
allow    proc.exec:**
allow    knowledge.read:**
allow    knowledge.write:**
allow    vault.read:**
allow    mcp.call:**
allow    mcp.call:demo/uppercase
allow    mcp.call:demo/*
allow    tool.call:**
allow    plugin.call:**
said     '42'
```

### mcp-call (PASS)

```text
stop     stop.answer
turns    2
tokens   input 19777 output 209 reasoning 126 cache_read 19200
spent    24016 weighted tokens
cells    1
attempts 1
  cell-1 ok {'content': [{'text': 'HARNESS', 'type': 'text'}], 'isError': False}
calls    1 ok, 0 failed
events   17 in /tmp/opencode/capability-live/.replen/sessions/fae11d2bfbd0/events.sqlite
allow    model.call:*
allow    net.http:http://127.0.0.1:35519/v1
allow    fs.read:**
allow    fs.list:**
allow    fs.write:**
allow    fs.edit:**
allow    fs.delete:**
allow    fs.move:**
allow    git.read:**
allow    git.write:**
allow    proc.exec:**
allow    knowledge.read:**
allow    knowledge.write:**
allow    vault.read:**
allow    mcp.call:**
allow    mcp.call:demo/uppercase
allow    mcp.call:demo/*
allow    tool.call:**
allow    plugin.call:**
said     HARNESS
```
