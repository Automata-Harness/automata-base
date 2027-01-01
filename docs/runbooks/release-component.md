# Runbook: release a component

1. Merge the release-plz version/changelog PR into `dev` (squash).
2. Open the release PR `dev -> main` (the only allowed source for `main`).
   `ci-required`, `secret-scan`, `dependency-review` and `source-is-release`
   must pass and an owner/maintainer must approve; the merge is a merge
   commit because `main` allows merge commits.
3. Create the protected `v*` tag on the merge commit on `main`. The release
   workflow publishes the eligible crates to crates.io through the `release`
   environment and trusted publishing, and attaches the signed artifacts to
   the GitHub release.
4. `bump-component-pins` updates the umbrella gitlinks, `versions.toml` and
   `Cargo.lock`; then run install smoke and the rollback rehearsal.
5. GUI, Web and daemon crates are not published. Their tags still produce
   source artifacts, but no crates.io upload is performed.
