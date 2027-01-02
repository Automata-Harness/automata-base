# Runbook: Renovate

## Install (owner)

1. Install the Mend Renovate app on the `replen-harness` organization and
   grant it all 13 repositories.
2. Merge the onboarding PR into `dev`.
3. Keep the dependency dashboard issue; it is the queue for blocked updates.
4. After the public flip (C5.4), set `allow_auto_merge=true` on every
   repository. GitHub Free accepts the PATCH on a private repository but does
   not apply it.

## Policy

- `baseBranches: ["dev"]`; Renovate never targets `main` directly.
- Patch and minor updates automerge after `ci-required`; the merge strategy is
  squash. Major, digest and pin updates are manual. `minimumReleaseAge` is
  3 days for ordinary updates; vulnerability alerts bypass it.
- External dependencies are grouped by manager (`cargo`, `go`, `python`,
  `github-actions`).
- `replen-*` internal packages are disabled: internal pins are updated by
  `bump-component-pins` (C3.4), which also refreshes `Cargo.lock`,
  `versions.toml` and the umbrella gitlinks.
- Dependabot version PRs are disabled; GitHub vulnerability alerts stay on.

## Internal component pins

`bump-component-pins` (.github/workflows/bump-component-pins.yml) runs on a
schedule and on `workflow_dispatch`. It calls
`scripts/ops/bump-component-pins.py`, resolving each component's `dev`
HEAD, and updates `versions.toml`, `.gitmodules`, the umbrella gitlinks,
`Cargo.toml` git `rev` fields, and `Cargo.lock` git sources. The workflow
pushes branch `bump-component-pins` and opens or updates a pull request into
`dev`; it never pushes directly to `dev` or `main` and the PR is never
auto-merged.

The workflow authenticates as the replen-harness GitHub App using
`REPLEN_APP_ID` and `REPLEN_APP_PRIVATE_KEY`. This is owner-gated: the
App needs `contents: read` on the component repositories and
`contents: write` plus `pull_requests: write` on `replen` to push the
bump branch and open the PR. The current `replen-ci-reader` installation is
read-only; without those write permissions the workflow stops at push or PR
creation and an owner must grant them.

Local deterministic checks (the self-test is offline; a real dry-run
resolves component dev heads):

```sh
python3 scripts/ops/bump_component_pins_test.py
python3 scripts/ops/bump-component-pins.py --dry-run
```

## Validate

```sh
npx --yes --package renovate@45.60.4 renovate-config-validator
```

The app installation and the `allow_auto_merge` flip are owner-only manual
steps; the committed config is the source of truth.
