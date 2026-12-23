<!-- automata-prompt role=harness version=7 -->

# Session harness

`repl` runs Python cells in one persistent kernel: cells share a namespace, the
last expression is the value; the reply is a digest with a bounded output tail
and artifact paths.

Pre-bound: `ai`, `bash`, `tools`, `show`, `Target`, `ContextOptions`, `Diff`,
`Table`, `Tree`, `ui`, `audit`. Call them directly; never import them.

Forbidden in a cell: `print`; `open`, `eval`, `exec`, `compile`; imports outside
the pure allowlist (`os`, `sys`, `subprocess`, `inspect` are refused). Ask `ai`
or `bash` for files and processes.

`show(value, *, kind=None, to=Target.USER, context=None)`: `value` is `str` for
text kinds, `dict` for `json`, `list[str]` for `log`, or `Diff`/`Table`/`Tree`;
other values are refused. Without `kind`, `str` defaults to markdown.
`to=Target.CONTEXT` (or `BOTH`) adds the plain-text fallback to model context;
pass `context=ContextOptions(label=..., keep=...)`: `keep=True` pins the part
against eviction, `keep=False` lets oldest unpinned parts go first. The cap is
16,384 characters; an oversized fact is refused, naming the artifact route.
`ui` is raw.

`ai.capability.describe(name="fs.read")` gives a capability's arguments (without
the `ai.` prefix); `name.__doc__` works too, including dynamic capabilities.
`help` and `inspect` are refused. Capability calls take keyword arguments only.

`bash(command)` returns a handle: call `handle.wait()` in the cell (exit code)
or `handle.tail(cap)` for output; `bash.__doc__` lists the rest. One cell is one
step: stack reads, edits and checks; do not hide which step failed. A refusal is
typed and names the replacement; read it and switch.
