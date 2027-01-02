# Contributing

All repositories in this project are public. Follow
[GOVERNANCE.md](GOVERNANCE.md), [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md) and
[SECURITY.md](SECURITY.md); publish releases only through the documented
release PR on `main`.

## Dev bootstrap and architecture map

From a checkout with the pinned toolchains (Rust 1.100, Python 3.14, optional
Go 1.22, Node 22 for web tests):

    bash scripts/ci/checkout-submodules.sh
    bash scripts/bootstrap-dev.sh

This repository, <code>replen-base</code>, is both the single shared Rust library
package and the root/umbrella repository. It owns docs, examples, `install.sh`,
release pins in `versions.toml`, cross-repo gates and the Python runtime. The
other 13 Cargo packages are pinned submodules under `components/replen-*` (or
sibling checkouts `../replen-*`): `replen-daemon`, `replen-ui-web`,
`replen-tui-lib`, `replen-gui-lib`, and the nine binary repositories
`replen-cli`, `replend`, `replen-web`, `replen-tui`, `replen-tui-mcp`,
`replen-gui`, `replen-coord`, `replen-bench` and `replen-sandbox-exec`. Go
plugin SDK/plugins live under <code>plugins/</code> and Python REPL-Tools under
<code>repl-tools/</code>. Each Cargo repository has one root `Cargo.toml` and no
workspace members. Only `replen-base` and `replen-daemon` publish to crates.io;
binaries and internal libraries ship through signed releases and `install.sh`.
See [docs/architecture.md](docs/architecture.md) and [README.md](README.md).
Never duplicate component source in the root repository.

## Gates and checks

The shared gate contract is exit 0 clean, 1 violation, 2 cannot-run. A missing
tool is never green. Never use <code>--no-verify</code>. Checkout `cargo run`
builds required sibling binaries with the same profile; installed binaries
never auto-build, and `REPLEN_NO_AUTOBUILD=1` disables checkout auto-build.
Component packages resolve siblings with path dependencies under `../replen-*`
when checked out side by side, or `components/replen-*` in a submodule
checkout. Run each component gate from its own root (`cargo test --locked`,)
and set `REPLEN_NO_AUTOBUILD=1` for strict no-auto-build runs.

- Umbrella code gate: <code>bash scripts/ci/gates.sh</code>; config/metadata:
  <code>bash scripts/gates/config.sh</code>; integration:
  <code>bash scripts/ci/integration_gate.sh</code>; install smoke:
  <code>bash packaging/install_smoke_test.sh</code>.
- Targeted checks are acceptable during iteration, but the relevant repository
  gates must pass before review/release.
- Formatting: cargo fmt, taplo, shfmt, gofmt, ruff, and prettier (generated
  reference pages are prettier-ignored).
- Run <code>bash scripts/install-hooks.sh</code> in a repository to install the
  commit-message hook. A missing hook is not a reason to bypass checks.

## Commits, DCO and PRs

Use Angular commit messages, not conventional-commit shorthand:

    type(scope): lowercase imperative description

Allowed types: <code>build</code>, <code>chore</code>, <code>ci</code>,
<code>docs</code>, <code>feat</code>, <code>fix</code>, <code>perf</code>,
<code>refactor</code>, <code>revert</code>, <code>style</code>,
<code>test</code>. Subject <=72 chars, body lines <=80. Use
<code>BREAKING CHANGE:</code> for breaks; <code>type!:</code> is refused.

Every commit needs a DCO trailer:

    Signed-off-by: Your Name <you@example.com>

Use <code>git commit -s</code> and check with <code>scripts/check-commit-msg
--message "..." --require-signoff</code>. All changes land through PRs: feature/fix PRs target <code>dev</code> and release
PRs go from <code>dev</code> to <code>main</code>. Every PR requires one owner or
maintainer approval and all required checks (<code>ci-required</code>,
<code>secret-scan</code>, <code>dependency-review</code>; plus <code>source-is-release</code>
on <code>main</code>). PR branches must be linear (rebase on <code>origin/dev</code>,
no merge commits). Keep PRs scoped,
link evidence, and never commit secrets, sessions, runtime state or binaries.

## Plugin and documentation contributions

- Plugin authoring: the umbrella docs/plugin-authoring.md and
  the umbrella docs/extensions.md. Go plugins use manifest v2 typed
  capabilities; Python REPL-Tools are Python-only and MCP servers are declarative.
- Docs style: start with the user outcome and quickstart; distinguish current
  behavior from proposed/owner-gated behavior; keep examples executable and
  links relative; run <code>python3 scripts/ci/check_docs_links.py</code> and
  the docs site checks in the umbrella docs/docs-site.md.
- Ownership/review: CODEOWNERS routes every change to <code>@replen-harness/owners</code> and <code>@replen-harness/maintainers</code>; one approval is required.
  Maintainer rotation, triage cadence and response targets are in
  [MAINTAINERS.md](MAINTAINERS.md) and the umbrella docs/community/triage.md.
- Release process: merge `dev` into `main` through a release PR, tag
  `v*` on `main`, then umbrella pin update/lockfiles -> release
  dry-run/sign/verify -> install smoke -> rollback rehearsal; see
  the umbrella docs/runbooks/release-component.md,
  the umbrella docs/runbooks/release-umbrella.md and
  [ROADMAP.md](ROADMAP.md).
- Start with issues labelled <code>good first issue</code>,
  <code>help wanted</code> or <code>documentation</code>; templates in
  <code>.github/ISSUE_TEMPLATE/</code> capture reproduction and diagnostics.
