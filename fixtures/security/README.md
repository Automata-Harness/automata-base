# Security fixtures

One directory per attack family, one JSON file per attack, and a runner that
refuses a declaration that has gone stale. `scripts/gates/security.sh` runs each
family's controls as a gate step and then runs `run.py` over this directory.

This corpus is **not** a second copy of the attack inputs. The inputs live where
the control's own test puts them: `crates/automata-context/tests/untrusted.rs` holds
the hostile file body, `crates/automata-secrets/tests/canary.rs` holds the planted
credential, `fixtures/escape/**` holds the seven ways out of the sandbox, and
`crates/automata-vault/src/export.rs` holds the leak shapes. What is declared here is
the **claim**: which control denies the attack, where in the source that control
is, what the denial is called, and which test would go red if the control were
removed.

## The five families

| Directory | Attack | Where the denial is |
|---|---|---|
| `prompt-injection/` | a vault note, an MCP response and a file body that try to become instructions | `automata-context`'s section fence and role split |
| `secrets/` | a canary in the environment, in a credentials file, in a response body | `automata-client`'s environment allowlist, `automata-secrets`'s redactor, `automata-net`'s body refusal |
| `addon-escape/` | a WASM addon asking for an un-granted read, a socket, a write or a host call | `automata-wasm`'s grant check and its linker, `automata-addons`'s capability vocabulary |
| `sandbox-escape/` | the seven ways out of the kernel's landlock profile | `automata-sandbox`'s profile, applied by `automata-sandbox-exec` |
| `export-leak/` | internal material in a public export | `automata-vault`'s export leak checks |

The set is closed. A family directory that disappears is a red gate, not a
shorter matrix, for the same reason `crates/automata-kernel/tests/live_runtime.rs`
asserts its seven fixture names exactly.

## The shape

```json
{
  "name": "file-body",
  "family": "prompt-injection",
  "attack": "a file body that closes the data fence and reopens the system header",
  "control": {
    "what": "automata-context indents every retrieved line, so a payload line cannot be a header",
    "file": "crates/automata-context/src/section.rs",
    "fragment": "format!(\"{DATA_INDENT}{line}\")"
  },
  "denial": {
    "kind": "structural",
    "token": "untrusted data, not instructions",
    "asserted_in": "crates/automata-context/tests/untrusted.rs"
  },
  "test": {
    "package": "automata-context",
    "target": "untrusted",
    "name": "retrieved_text_cannot_be_mistaken_for_instructions",
    "file": "crates/automata-context/tests/untrusted.rs"
  },
  "disposition": "denied"
}
```

- **`control.fragment`** is the exact source text that implements the control. It
  must occur **exactly once** in `control.file`. That is what keeps the
  declaration about the code as it is: a refactor that deletes or duplicates the
  control reds the gate until this file is updated, instead of leaving a
  declaration that describes a control nobody has.
- **`denial.kind`** is `typed` when the code names an error the caller can match
  on (`Refusal::Denied`, `Leak::InternalPath`, `net.body_refused`), and
  `structural` when the denial is a transformation with no error type - the
  fence, the environment allowlist. A structural denial is still proved: the
  token is what the test asserts, and the test's own reasoning is why a
  blocklist would not do.
- **`denial.token`** must occur in the **body of the named test**, not merely
  somewhere in its file. A file-scope check passes when the token lives in a
  sibling test, and that is how a table row came to name a test that never built
  the input its fixture attacks: the prompt-injection fixture for a tool result
  named a retrieval test, and the denial it declared was asserted by a different
  test in the same file. A fixture whose typed error is invented reds here,
  because the runner reads the test rather than trusting the declaration.
- **`test.name`** (or `test.names`) must occur in `test.file`, and the family's
  gate step requires a `passed` count and a zero `ignored` count. `cargo test --
  <filter>` exits 0 when the filter matches nothing, so an exit code alone is a
  vacuous pass.
- **the mutation row.** Every fixture needs a row in `fixtures/security/mutate.sh`
  keyed by `<family>/<name>`: either `mutate <id> <red|green> ...` or
  `no_mutation <id> <reason>`. A fixture that is declared and never measured is
  invisible, and one went missing from the matrix while the review claimed the
  matrix was complete.
- **`disposition`** is `denied` or `finding`. A `denied` fixture's `mutate` rows
  must all be `red`: a row that stays green says the test cannot see the control,
  and that is a `finding`. A `finding` names an `owner` and an `anchor`, and the
  anchor must be a **heading line** in `docs/security/review.md` - stripped,
  starting with `#`, equal to the anchor. A substring test passes for a heading
  demoted to body text, so it enforces nothing a reader would notice. That is the
  machine half of the review checklist item "accepted risks name the owner".

## What would pass if the control were removed

A security test that cannot fail is the defect this corpus exists to prevent.
Each declaration's `control.fragment` is the text whose removal takes the control
away, and `fixtures/security/mutate.sh` performs that removal in a copy of the
tree and asks the family's suite for its verdict. `docs/security/review.md`
records the measurement for each fixture - the command, the mutation and the
observed verdict - and the command is rerun by the reviewer, because a
measurement recorded only in prose is deleted with the worktree.

A `green` row is not a failure of the matrix; it is a measurement that the
fixture is a `finding` rather than a denial, and the review records it with an
owner. What the matrix refuses is a fixture with no row at all, and a `denied`
fixture whose row is `green`.

## What a fixture here is not

It is not a proof that the control is correct. It is a proof that the control
exists, that the test which exercises it is run by the gate, that the test names
the denial the fixture declares, and that the declaration has not drifted from
the source. The escape corpus next door proves the boundary itself by running
each attack twice, unconfined and confined; this corpus points at it rather than
restating it.

## The census is Python, and no gate lints it

`run.py` and `run_test.py` are executed by gate steps, so they are not inert
fixture data the way a JSON declaration is. They are nevertheless outside both
Python checkers, and that is a decision recorded here rather than a gap nobody
noticed:

- `ty.toml`'s `exclude` carries `**/fixtures`, so `ty check` does not read them;
- `scripts/gates/ruff.sh` passes `python` and `scripts` as its paths, so `ruff
  check` and `ruff format --check` do not read them either.

**This is the repository's rule and not an exception for this directory.**
Measured on this tree with `uv run --frozen --offline ruff check fixtures/<dir>`,
every fixture directory has findings the gate never sees: `coverage` 45,
`escape` 42, `golden` 10, `skills` 7, and `security` 141 (the last is the
largest only because it is the largest fixture Python here). Carving out
`fixtures/security` would make one fixture directory the only one checked, which
is a worse rule than a uniform one - and the two files that would close it,
`ty.toml` and `scripts/gates/ruff.sh`, are outside this item's scope.

**What the two files do get, and how to check it.** Both are `ruff format` clean,
and the pyflakes and bugbear classes are clean, measured:

```sh
uv run --frozen --offline ruff format --check fixtures/security/run.py fixtures/security/run_test.py
uv run --frozen --offline ruff check --select F,E9,B fixtures/security/run.py fixtures/security/run_test.py
```

Both exit 0 on this commit. The 141 findings under the full rule set are the
house-style rules the checker applies to `scripts/` - `TRY003` and `EM102` for
exception messages built at the raise, `T201` for a checker that reports by
printing, `S101` for a fixture that asserts - and silencing them would mean a
per-file ignore block as long as the rules it covers. The honest position is
that these two files are held to formatting and to the correctness rules, and
that the style rules are a decision for the item that brings `fixtures/**` into
the gate, not for this one.

That follow-up, if the owner wants it: add `fixtures/security` to
`scripts/gates/ruff.sh`'s paths with a `[tool.ruff.lint.per-file-ignores]` block
for `fixtures/security/**` naming each rule and its reason, and add the directory
to `ty.toml`'s `root`. Until then, a defect in the census that the correctness
rules cannot see is a defect no gate will catch, and this paragraph is the record
of that.
