# Runbook: release the umbrella bundle

1. Ensure every component pin in `versions.toml` matches its expected release
   tag/commit and the full component matrix is green.
2. Run `bash scripts/ci/gates.sh` (includes integration gate) and
   `bash packaging/install_smoke_test.sh` cold-cache, plus
   `python3 packaging/release_test.py`.
3. Tag the umbrella `v*`. The release workflow builds the target matrix
   (`linux-x86_64`, `linux-aarch64`, `macos-arm64`, `macos-x86_64`) on native
   runners with locked toolchains, producing deterministic archives, CycloneDX
   SBOMs, SLSA provenance, optional Linux `.deb` packages and fragments.
4. The protected `release` environment job assembles the fragments, signs
   `SHA256SUMS` with `REPLEN_RELEASE_SIGNING_KEY`, verifies the directory
   with `packaging/verify_release.py` and attaches GitHub build provenance.
   Tag pushes and `workflow_dispatch` default to `dry_run: true` (no GitHub
   Release). Creating a GitHub Release requires an explicit owner
   `workflow_dispatch` with `dry_run: false` in the protected environment. The
   release publishes the eligible crates to crates.io; GUI/Web/daemon crates
   remain unpublished.
5. Local dry-run evidence:
   `python3 packaging/release.py build --tag v0.1.0 --target linux-x86_64
--out-dir dist --ephemeral-key --dry-run` then
   `python3 packaging/verify_release.py --release-dir dist
--public-key dist/release-pubkey.pem --allow-dry-run`.
6. Post-release: verify with the pinned public key, install into a scratch prefix
   with `packaging/install-release.sh`, run `replen --version` and
   `replen doctor`, exercise `replen-update check` / `rollback`, uninstall,
   and run `scripts/ops/visibility_policy.py`.

## Publishing the 68 crates (owner-gated)

The first crates.io publication is owner-gated: create the scoped bootstrap
`CARGO_REGISTRY_TOKEN` per
[production-activation.md](production-activation.md) before running the
publish script. No crates are published yet; this section documents the
intended procedure only.

The script publishes the 65 `replen-base` crates in Cargo dependency order,
starting with the `replen-core` canary, then `replen-cli`, `replen-tui`
and `replen-tui-mcp`. It runs `cargo publish -p <crate> --locked` one crate
at a time and writes a checkpoint atomically after each success (default
`~/.cache/replen/publish-checkpoint.json`, or `--checkpoint PATH`). An HTTP
429 response is retried after `Retry-After`, or a bounded exponential backoff
when the header is absent. A crate version that already exists on crates.io is
recorded as an idempotent success; any other failure stops the run. The token
is read only from `CARGO_REGISTRY_TOKEN`, never from arguments or files.

```sh
bash scripts/release/publish-workspace.sh --help
bash scripts/release/publish-workspace.sh --dry-run
CARGO_REGISTRY_TOKEN=... bash scripts/release/publish-workspace.sh --canary
CARGO_REGISTRY_TOKEN=... bash scripts/release/publish-workspace.sh
CARGO_REGISTRY_TOKEN=... bash scripts/release/publish-workspace.sh --from replen-errors
```

Use `--workspace PATH` (repeatable) to point at sibling `replen-base`,
`replen-daemon` and `replen-tui` checkouts instead of the umbrella
submodules. crates.io allows 5 new crates in a burst and then 1 new crate per
10 minutes, so the full 68-crate run is expected to take roughly 10-12 hours;
rerunning the same command resumes from the checkpoint after an interruption.
