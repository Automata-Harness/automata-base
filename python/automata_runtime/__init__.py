"""The kernel runtime's package.

`python -m automata_runtime` is the interpreter: a CPython process that serves the
kernel wire, keeps one namespace between cells, and can write that namespace to a
file and read it back after it has died. The pieces:

* :mod:`automata_runtime.runtime` is the loop, the two threads and the frames it
  answers;
* :mod:`automata_runtime.namespace` is the dict a cell runs in, and the fd redirect
  that keeps a cell's bytes off the wire;
* :mod:`automata_runtime.snapshot` is snapshot and restore, one binding at a time,
  with every binding that did not travel named in the report;
* :mod:`automata_runtime.interrupt` is how a cell is stopped, and the rule that an
  interrupt arriving with no cell in flight applies to the next one;
* :mod:`automata_runtime.ai` is the capability surface a cell calls: the generated
  stubs, the one route to the host, and the typed refusal a call raises. Its
  Python half of the bridge is :mod:`automata_runtime.ai._bridge`;
* :mod:`automata_runtime.bash` is a background command: its output is a file, its
  handle is what a cell keeps, and its kill is a group signal;
* :mod:`automata_runtime.policy` is the cell language: the module allowlist, the
  builtins table, the AST check that runs before a cell compiles, and the audit
  hook that records and refuses what the first three could not see. Those are
  guardrails against accident and the module says so in one place; the boundary
  is landlock and the permission broker;
* :mod:`automata_runtime.wire` is the one-object-per-line stream;
* :mod:`automata_runtime.protocol` is the caps and the version, mirrored from
  ``crates/automata-kernel/src/protocol.rs`` and held to it by a Rust test, so the
  two halves of one protocol cannot drift apart silently.

The runtime imports the standard library and one pinned dependency, `dill`, and
imports `dill` only when a snapshot asks for it. :mod:`automata_runtime.stub` is
`R2.1`'s protocol fixture: it answers documented frames for directives rather
than executing Python, and it stays because the conformance suite drives the
supervisor through a real child process with it.
"""

from __future__ import annotations

__all__ = [
    "ai",
    "bash",
    "interrupt",
    "namespace",
    "policy",
    "protocol",
    "runtime",
    "snapshot",
    "stub",
    "wire",
]
