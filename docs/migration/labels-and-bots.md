# Labels, bots and release automation

- `.github/labels.yml` is the label source of truth in every repo, covering
  `area/*`, `kind`/standard types, `priority/*`, `status/*`, `size/*`,
  `good first issue`, `help wanted`, `release`, `breaking-change`.
- `scripts/ops/sync_labels.py` syncs labels via `gh` (`--dry-run` supported).
- `.github/labeler.yml` path rules are applied by `scripts/ops/apply_labels.py`
  on pull requests (runs as `DRY_RUN=1` locally).
- Renovate (`renovate.json5`) is the dependency/action/submodule updater.
- `release-plz.toml` is prepared in dry-run/private mode (`publish = false`);
  no registry publish is wired.
- Angular PR-title and DCO checks are the repository's own
  `scripts/check-commit-msg` + `scripts/ci/check_commits.py`, never a default
  Conventional Commits action with a different type set.
