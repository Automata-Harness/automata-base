# Restructure workflow report (V2)

Date: 2027-01-02
Environment: canonical sibling checkouts under /home/fluffy/workspace/replen,
temp checkout/prefixes under /tmp/opencode, TZ=UTC, LC_ALL=C.UTF-8, offline.

## Scenarios

- Web assets from replen-ui-web (scripts/build-web.sh --assets-only): exit 0;
  assets in /tmp/opencode/ui-web-assets (app_bg.wasm, app.js, app.d.ts,
  boot.js, index.html, styles.css, app_bg.wasm.d.ts; log at
  /tmp/opencode/repo-verify/replen-ui-web.log).
- Per-binary cargo run --release --locked --offline smoke for all nine
  binaries from the canonical sibling checkouts: EXIT=0 (/tmp/opencode/v2-binaries.log).
  replen --version -> replen 0.1.0; replend --help, replen-web --help,
  replen-tui --help, replen-tui-mcp --help, replen-gui --help,
  replen-coord --help, replen-bench --help all exit 0 with their usage;
  replen-sandbox-exec --explain prints the profile with landlock abi 11 and
  the single rw /tmp/opencode grant.
- REPLEN_NO_AUTOBUILD=1 refusal, REPLEN_DAEMON missing override, checkout
  sibling autobuild with inherited CARGO_TARGET_DIR poison cleared, PATH
  override, REPLEN_SANDBOX_EXEC override and wrong-name refusal: exit 0
  (/tmp/opencode/v2-devbuild.log). Observed: no-autobuild exit 1 cannot find
  daemon and no fake target; missing REPLEN_DAEMON names the missing path;
  autobuild built sibling target/debug/replend despite CARGO_TARGET_DIR poison
  (no poison directory created); PATH override TUI --once exit 0; doctor
  --sandbox with REPLEN_SANDBOX_EXEC showed landlock abi 11 and 13 grants;
  wrong-name launcher exited 1 naming the rule.
- Source install (install.sh --install/--verify/--uninstall): install smoke
  EXIT=0 (9 binaries, runtime, plugins, tools, manifest verify and uninstall);
  dedicated prefix install + verify EXIT=0 (/tmp/opencode/source-install-prefix.log).
- Signed release bootstrap install, check, update v0.1.0 -> v0.2.0, rollback and
  install.sh --verify: EXIT=0 (/tmp/opencode/v2-signed.log); both release
  directories verified signature, checksums, SBOM and provenance; bootstrap
  installed v0.1.0; check reported update_available true; update installed
  v0.2.0 with previous v0.1.0; rollback restored v0.1.0; manifest verified.
- Package audit dry-runs: see verification/package-audit.md (passed).

## Evidence

- /tmp/opencode/v2-binaries.log
- /tmp/opencode/v2-devbuild.log
- /tmp/opencode/v2-signed.log
- /tmp/opencode/source-install-prefix.log
- verification/package-audit.md
