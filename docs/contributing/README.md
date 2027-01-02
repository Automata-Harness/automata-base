# Contributor handbook

See [CONTRIBUTING.md](../../CONTRIBUTING.md) for the canonical guide and
[MAINTAINERS.md](../../MAINTAINERS.md) for ownership/rotation.

## Fresh contributor path

1. Clone privately and run the submodule checkout plus
   <code>bash scripts/bootstrap-dev.sh</code>.
2. Read the architecture map in [docs/architecture.md](../architecture.md) and
   [README.md](../../README.md).
3. Pick an issue labelled <code>good first issue</code>, <code>help wanted</code>
   or <code>documentation</code>; ask in the private channel if scope is unclear.
4. Run targeted checks while editing, then <code>bash scripts/ci/gates.sh</code>
   and <code>bash scripts/gates/config.sh</code> before requesting review.
   Missing tools are exit 2 (never green).
5. Commit with Angular message and DCO sign-off (<code>git commit -s</code>);
   run <code>scripts/check-commit-msg</code>.
6. Open a scoped PR with evidence and follow review/ownership rules; no secrets,
   sessions, runtime state or binaries.

## Documentation style

Lead with user outcome and a runnable quickstart; separate current behavior from
owner-gated/proposed work; use relative links and executable examples; run
<code>python3 scripts/ci/check_docs_links.py</code> and the local docs site checks
in [docs/docs-site.md](../docs-site.md).

## Plugin authoring

Follow [docs/plugin-authoring.md](../plugin-authoring.md): Go plugin manifest
format, closed runtime/UI capabilities, typed host effects and conformance tests.
Python REPL-Tools are Python-only; MCP servers are declarative. Do not bypass
capability or signature/trust checks.

## Recorded dry run

Run <code>bash scripts/community/contributor_dry_run.sh</code> to exercise the
fresh-contributor onboarding path in an isolated archive: bootstrap
prerequisites, hook install, DCO-signed sample commit, commit-message check,
docs link check and community policy validation. Evidence is recorded under
/tmp/opencode/evidence/EX-06/.
