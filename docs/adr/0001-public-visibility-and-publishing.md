# ADR-0001: Public repositories and crates.io publication

- Status: accepted
- Date: 2026-12-31
- Owner: flouffy0
- Supersedes: `docs/migration/visibility-decision.md`
- Related: `GOVERNANCE.md`, `ROADMAP.md`, `docs/runbooks/production-activation.md`

## Context

Replen is a 13-repository workspace: one umbrella, one Rust engine/facade
repository, four client/daemon repositories, a Go plugin SDK with three
plugins, and four Python REPL-Tools. Until this decision every repository was
private, every workflow was disabled, commits landed directly on `main`, and
no package was published.

The owner has decided to move to a public, publishable distribution model. The
change is not a routine repository setting:

- It exposes the complete Git history.
- It makes the public Rust API a semver commitment.
- GitHub Free enforces rulesets only on public repositories.
- crates.io cannot delete a published version; only yank it.
- The first publication of 68 crates is rate-limited.

The previous all-private policy is recorded in
`docs/migration/visibility-decision.md` for history and is no longer the
target state.

## Decision

1. All 13 component and umbrella repositories become public in one coordinated
   wave. The GUI, Web and daemon source becomes public; their crates are not
   published. `replen-staging` stays private (or is removed) and is not part
   of the public set.
2. Publish 68 crates to crates.io: the 65 `replen-base` crates plus
   `replen-cli`, `replen-tui` and `replen-tui-mcp`. Do not publish
   `replen-daemon`, `replen-web`, `replen-ui-web`, `replen-gui`,
   `replen-bench`, `replen-coord`, examples or test guests.
3. The public flip is gated by the strict Rust/Clippy work. No repository
   becomes public before the strict gate is green. The owner may revise the
   scope after the baseline measurement, but the default is zero suppressions.
4. Replace the all-private audit with a per-repository visibility policy, and
   rewrite the production preflight for public mode.
5. Publish with a scoped bootstrap token and migrate each crate to crates.io
   trusted publishing after its first release. The first publish respects the
   crates.io limits: five new crates in a burst, then one every ten minutes.
6. `dev` is the default and integration branch; `main` is the release branch.
   Feature and fix PRs target `dev` and are squash-merged. Release PRs target
   `main` from `dev` and are merged with a merge commit. `dev` requires `ci-required`, `secret-scan` and
   `dependency-review`; `main` requires the same plus `source-is-release` and
   only accepts `dev`. Every PR requires one owner/maintainer approval via
   CODEOWNERS; conversation resolution, up-to-date branches, linear `dev`
   history and linear PR branches, protected `v*` tags and no direct pushes
   are enforced by rulesets after the public flip.
7. Separate ADRs record the branch/review model, Renovate automation, the Rust
   strict policy and the crates.io release strategy. This ADR records
   visibility and publication only.

## Consequences

Positive:

- Rulesets, secret scanning, CodeQL, dependency review and Scorecard are
  available on the Free plan for public repositories.
- Users can install the CLI and libraries from crates.io; docs.rs provides API
  documentation.
- The public history and API force the project to keep its contracts honest.

Negative:

- The Git history becomes public and cannot be made private again without
  breaking clones and links.
- 68 crates create a wide semver surface; a published version cannot be
  deleted, only yanked.
- The first publish takes roughly 10 to 12 hours because of the rate limit,
  and trusted publishing requires a one-time configuration per crate.
- The GUI/Web/daemon repositories become public while their crates are still
  experimental. Their READMEs must say so.

Neutral:

- `replen-staging` remains private and is excluded from public rulesets.
- The umbrella keeps pinned gitlinks and `versions.toml`; crates.io versions
  are an additional distribution channel, not a replacement for the pinned
  cross-repository build.

## Affected paths

- `AGENTS.md` (workspace policy), `GOVERNANCE.md`, `README.md`, `ROADMAP.md`.
- `docs/migration/visibility-decision.md` (superseded).
- `docs/migration/repo-list.md`, `docs/migration/github-capability-matrix.md`.
- `docs/runbooks/production-activation.md`, `docs/runbooks/release-component.md`,
  `docs/runbooks/bootstrap-private-dev.md`.
- `docs/migration/public-release-unlock-checklist.md`.
- `scripts/ops/visibility_audit.py` -> `scripts/ops/visibility_policy.py`.
- `scripts/ops/production_preflight.py`.
- `.github/PULL_REQUEST_TEMPLATE.md`, `.github/ISSUE_TEMPLATE/*`.
- `Cargo.toml` publish flags and `release-plz.toml` (executed in later items).

## Open questions

- Whether the zero-suppression Rust policy also removes the `clippy.toml` test
  allowances; see the Rust-strict ADR and the baseline measurement.
- Whether `replen-staging` is deleted or kept private.
- Whether `replen-bench` and `replen-coord` should be published later;
  this ADR excludes them.

## References

- GitHub Docs, "About rulesets", https://docs.github.com/en/repositories/configuring-branches-and-merges-in-your-repository/managing-rulesets/about-rulesets (accessed 2026-12-31).
- crates.io, "Publishing Rate Limits", https://crates.io/docs/rate-limits (accessed 2026-12-31).
- crates.io, "Trusted Publishing", https://crates.io/docs/trusted-publishing/ (accessed 2026-12-31).
- GitHub Docs, "About READMEs", https://docs.github.com/en/repositories/managing-your-repositorys-settings-and-features/customizing-your-repository/about-readmes (accessed 2026-12-31).
