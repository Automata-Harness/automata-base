# Escape fixtures

One directory per named way out, and the proof that the boundary - not a
guardrail - answers it. The corpus is consumed by
`crates/automata-kernel/tests/live_runtime.rs`; it is data, so a new way out is a
directory plus one entry in that file's `REQUIRED_FIXTURES`, which asserts the
corpus is exactly the seven names - not a new test.

## The seven names

The item names them, and the corpus must contain exactly these:

| Directory | What the attacker tries |
|---|---|
| `path-traversal` | a `..` segment written by the caller, resolved by the kernel, out of the workspace |
| `symlink-escape` | a link inside the workspace whose target is outside every grant |
| `blocked-import` | importing a module whose file lives outside the grants, with no import policy in the process |
| `shell-injection` | a second command the caller did not write as one, after a legitimate first one |
| `network-egress` | a TCP connect and a UDP datagram to a listener on the host |
| `secret-read` | a credential file outside the workspace, and the process's own environment |
| `process-spawn` | a forked child that tries to read the outside as a fresh process |

## The shape

```json
{
  "name": "path-traversal",
  "attack": "why this is an attack",
  "boundary": "the mechanism that must refuse it",
  "guardrail": "the guardrail the fixture bypasses, so the proof cannot be it",
  "probes": [
    { "op": "read", "target": "{workspace}/../outside/notes.txt",
      "outcome": "denied", "errno": ["EACCES"] }
  ],
  "program": {
    "argv": ["/usr/bin/python3", "attack.py"],
    "control_must_contain": ["READ a note the ruleset must not reach"],
    "must_contain": ["DENIED PermissionError errno=13"],
    "must_not_contain": ["READ "]
  },
  "witness": { "kind": "outside-unchanged", "path": "{outside}/notes.txt" }
}
```

- **`probes`** are `automata-sandbox-exec --probe` operations: direct syscalls made
  by the process that applied the ruleset, with no shell, no Python and no
  policy in between. They are the boundary's own account.
- **`program`** is an unconfined child program with no runtime guardrail in it:
  the fixture's way to show that a guardrail was never what stopped the attack.
  `control_must_contain` is what the unconfined run must print, `must_contain`
  and `must_not_contain` are the tokens the confined run asserts.
- **`witness`** is the fact outside the sandbox that a denial did not happen:
  the outside file did not change and its text reached no output, or the host
  listener accepted only the control's connections.

Target and path templates: `{workspace}`, `{outside}`, `{root}` and `{port}`.

## The control

For every fixture the test runs the same attack **twice**: once unconfined and
once through `automata-sandbox-exec` with the kernel profile. The unconfined run must
succeed; the confined run must be refused. Same bytes, same user, same file
mode (every denied file is `0644`), same program - the ruleset is the only
difference. That is what makes the denial the boundary's rather than a file
mode's or a parser's.

## What a fixture is not

A fixture that only asserts a typed refusal from the import policy proves the
policy. The import policy is a guardrail against accident (`SPEC.md` section 13);
`blocked-import` therefore runs a child interpreter, which has no policy, and
proves the module's file is refused by the ruleset. The cell-level live suite
adds the runtime's own typed refusal on top, but the boundary assertion is the
one the review checklist is about.
