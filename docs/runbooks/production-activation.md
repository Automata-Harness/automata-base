# Public activation runbook (owner-gated)

The target state is public repositories and crates.io publication, recorded in
[ADR-0001](../adr/0001-public-visibility-and-publishing.md). Do not flip any
visibility, workflow, ruleset or release protection until the strict Rust gate
is green and the owner decision is recorded in
`/tmp/opencode/evidence/EX-01/owner-decision.md`.

## Owner actions

1. **2FA and access**: require 2FA for the organization, confirm the owner
   account and recovery codes, create a least-privilege GitHub App for
   automation, and remove the temporary `REPLEN_SUBMODULE_TOKEN` repository
   secrets. Verify expiry/rotation and confirm no secret values appear in logs.
2. **Strict Rust gate**: make `cargo fmt --check`, `cargo clippy --workspace
--all-targets --all-features --locked -- -D warnings`, rustdoc and tests
   green in all five workspaces with zero `#[allow]`/`#[expect]` suppressions
   and `max-fn-params-bools = 0`. `lint_policy` must fail on a new suppression.
   This gate blocks the public flip.
3. **Public flip**: run `gitleaks` over the full history, remove personal paths
   and secrets, confirm every submodule is public, then make the 13 repositories
   public in one coordinated wave. `replen-staging` stays private.
4. **Rulesets and required checks**: review `ops/rulesets.toml`; dry-run
   `python3 scripts/ops/rulesets.py --dry-run`; apply with `--org replen-harness
--apply` after the public flip. `dev` requires one owner/maintainer approval via CODEOWNERS plus
   `ci-required`, `secret-scan` and `dependency-review`, with linear history
   and linear PR branches; `main` requires the same plus `source-is-release`,
   accepts only `dev`, and allows the release merge commit. Tags `v*` are
   protected; no bypass. Verify with `python3 scripts/ops/org_audit.py --org replen-harness`
   and `python3 scripts/ops/visibility_policy.py --org replen-harness`.
5. **Workflows and security**: enable CI, labels, main-policy, release and
   security workflows; enable secret scanning/push protection, Dependabot
   alerts, CodeQL, dependency review and Scorecard where the public plan
   permits. Confirm pinned action SHAs, read-only tokens, no
   `pull_request_target`, no `continue-on-error`, and no cache on untrusted
   events. Install Renovate on the 13 repositories.
6. **crates.io**: create the scoped bootstrap token for `replen-*`, store it
   in the `release` environment, publish the 68 crates with the pacing script,
   then configure trusted publishing per crate and revoke the token. Configure
   docs.rs metadata and verify `cargo add`/`cargo install`.
7. **Release dry-run and rollback**: tag a component, open the umbrella pin PR,
   run the release dry-run/signed bundle, install smoke and rollback drill using
   `scripts/ci/compat_rollback_drill.sh` and packaging scripts; record artifact
   digests and rollback proof.

## Offline checks

These checks do not require owner credentials. Run them after the policy
scripts land (C0.2/C0.3):

```sh
python3 scripts/ops/rulesets.py --dry-run > /tmp/opencode/evidence/EX-01/rulesets.json
python3 scripts/ops/rulesets_test.py
python3 scripts/ops/source_is_release_test.py
python3 scripts/ops/production_preflight_test.py
python3 scripts/ops/org_audit.py --self-test
python3 scripts/ops/production_preflight.py --org replen-harness > /tmp/opencode/evidence/EX-01/production-preflight.json
python3 scripts/ops/visibility_policy.py --fixture <public-repo-fixture.json>
```

Any non-owner or unauthenticated run must stop at the corresponding owner
action; absence of `gh`/token is exit 2 (never green).
