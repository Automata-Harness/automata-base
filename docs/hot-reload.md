# Generationed hot reload

Status: implemented by T-26..T-29 and documented by T-24. The daemon reloads
configuration, providers/credentials, permissions, Go plugins, REPL-Tools and
environment profiles through one staged, generationed pipeline. A failure keeps
the last-known-good generation serving and reports a typed diagnostic; no reload
path mutates a live terminal's environment or silently substitutes current code
for a recorded generation during replay.

## Pipeline

1. Hash watched inputs (config/permission layers from `src/replen-config`, provider and credential
   artifacts, trust records, plugin directories, REPL-Tool packages and
   `.replen/environments.toml`), ignoring runtime/cache/self-write noise.
2. Stage an immutable generation: resolved config, permission evaluator, provider
   catalogue/transports, trust state, extension config and environment metadata.
   Validate TOML/resolver/trust pins, instantiate changed transports/credentials,
   build and health-check swapped plugins, and stage REPL-Tool snapshots off to
   the side.
3. Commit atomically with a new generation and publish typed events
   (`config.changed`, `permissions.changed`, `providers.changed`,
   `config.diagnostic`, plugin reload/drain records and REPL-Tool/environment
   reload events). Any failure discards the stage and keeps the old generation
   with file/key/component diagnostics.
4. Drain: active streams and in-flight calls finish on their old implementation;
   new calls use the committed generation. Provider transports close after drain;
   old plugin processes/calls and REPL-Tool snapshots are retired only after
   in-flight work drains.

Permissions, trust checks and sandbox policy are always evaluated against the
current generation, even inside an old run, so tightening applies immediately to
the next call. startup-only keys (socket/bind/state paths) return an explicit
live-set refusal and require restart.

## Coverage and runnable commands

Run these from the umbrella or the named component repository:

- Config, provider, credential, permission and staging pipeline:
  `cd components/replen-daemon && cargo test --locked --lib generation::tests::`
  covers valid reload typed events, invalid TOML/resolver refusal, untrusted
  provider change, staging failure naming the component, provider swap keeping
  an active lease on the old transport/draining after, permission tightening
  inside an existing run, plugin reload event audit and reload-under-load.
- Go plugin hot swap, health failure rollback and drain:
  `cargo test --locked --test replen_plugins_staged_reload`
  covers live swap keeping an in-flight call on the old process, failed health
  check keeping the old instance serving, stuck-call drain and repeated swaps
  leaving no old process.
- REPL-Tool reload and dynamic `replen` proxies:
  `uv run --frozen pytest python/tests/test_repl_tools_generation.py`
  covers added/changed/removed tools, signature errors, invalid manifest/syntax/
  import rollback, existing Python terminal use without restart, same-second
  same-size module rewrite freshness and journal tool generation/hash records.
- Environment profile / classic nix-shell changes:
  `uv run --frozen pytest python/tests/test_environment_profiles.py::test_environment_hot_reload_keeps_existing_terminal_environment`
  covers a new profile generation, new terminals receiving the new hash while an
  existing terminal keeps its old environment, and atomic rejection of invalid
  profile edits. Reload never mutates a live terminal environment.
- Permission tightening between calls and generation-aware replay:
  `uv run --frozen pytest python/tests/test_terminal_stress.py::test_reload_under_load_stress_covers_failure_swap_permissions_and_drain python/tests/test_terminal_replay_diagnostics.py`
  covers tightening a write policy between two calls in one run and replay
  reporting missing/changed generations explicitly.
- End-to-end orchestration: `bash scripts/e2e/terminal_e2e.sh` in the umbrella
  runs the supervisor reload scenarios, daemon/plugin/Python hot-reload suites,
  Web Playwright (components/replen-ui-web/tests/web/run.mjs) and TUI MCP
  (components/replen-tui/tests/tui/mcp_terminal.py) UI checks; raw logs live under
  `/tmp/opencode/evidence/T-23/run/`.

A documentation consistency check is provided by
`python3 scripts/ci/check_hot_reload_docs.py`; it fails if this file stops
covering one of the required topics or drops a referenced test path.
