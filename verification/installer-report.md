# Signed installer and update/rollback report (P0)

Date: 2027-01-02
Repository: /home/fluffy/workspace/replen/replen-base

## Deliverables

- packaging/bootstrap-release.sh: one-line bootstrap installer supporting
  --release-dir <local signed release> or --base-url <https://...>, owner-pinned
  public key, target selection, prefix install, local/remote updater helper
  loading, PATH/REPLEN_PYTHON_PATH guidance.
- packaging/install-release.sh, packaging/release.py, packaging/verify_release.py,
  packaging/updater.py, packaging/release_common.py: deterministic signed release
  directory, checksums, Ed25519 signature, CycloneDX SBOM and SLSA provenance,
  transactional update and rollback, no unsigned fallback.
- install.sh remains the source install path and replen-update is installed for
  check/update/rollback/status.

## Tests and smoke

- bash -n packaging/bootstrap-release.sh: exit 0; shell lint gate clean.
- packaging/release_test.py: exit 0, 5 tests OK (positive/negative signature,
  tampered artifacts/index/SBOM/provenance rejected, wrong key rejected,
  reproducible output, install/update/rollback/uninstall, remote download
  verification and scratch cleanup, unrelated files survive, non-empty fresh
  prefix refused). Log: /tmp/opencode/release-test.log.
- packaging/install_smoke_test.sh (real release build + install + verify +
  uninstall of all nine binaries, licenses, runtime, REPL-Tools, plugins and
  updater): exit 0; --install/--verify/--uninstall all behaved and the prefix
  was removed (/tmp/opencode/install-smoke3.log).
- local signed release v0.1.0 -> v0.2.0 bootstrap-release install, replen-update
  check/update/rollback/status and install.sh --verify: exit 0; signature,
  checksums, SBOM and provenance verified for both releases; bootstrap
  installed v0.1.0, update moved to v0.2.0, rollback restored v0.1.0 and the
  manifest verified (/tmp/opencode/v2-signed.log).
- source install prefix for V3: install.sh --install and --verify exit 0 into
  /tmp/opencode/replen-prefix-v1 (188 MiB, manifest verified; log at
  /tmp/opencode/source-install-prefix.log).

## Evidence

- /tmp/opencode/release-test.log
- /tmp/opencode/install-smoke3.log
- /tmp/opencode/v2-signed.log
