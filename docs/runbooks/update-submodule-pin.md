# Runbook: update a component pin

1. Land the component change through a PR on `dev`; wait for `ci-required`
   green and owner/maintainer review.
2. In the umbrella worktree, fetch the component `dev` commit, check out that
   exact commit in the submodule path (never `update --remote` in CI), and
   update its entry in `versions.toml` to the same commit.
3. Run `bash scripts/gates/config.sh` (pin/version check),
   `bash scripts/ci/integration_gate.sh`, and `bash packaging/install_smoke_test.sh`.
4. Commit the gitlink and `versions.toml` together (`chore(pins): ...`), open a
   PR into `dev`; no auto-merge. Owners advance `main` only through the release
   PR flow.
