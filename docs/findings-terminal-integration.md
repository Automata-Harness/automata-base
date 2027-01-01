# Terminal integration findings register (T-25)

Status: closed. Date: 2026-12-25. Owner: opencode.

This register consolidates defects discovered by the terminal stress,
adversarial, replay, MCP, e2e, hot-reload and UI suites (T-15/T-16/T-17,
T-21/T-22/T-23, T-26..T-29, T-35). All listed defects are fixed with a
failing-before reproducer or baseline log and a passing regression test.
Zero open blocker/high findings remain. The deferred residual risks are
owner-gated QA-05 penetration-test/security sign-off items recorded in
`~/opencode/plan/replen-production-readiness.md` (QA-05), not unreviewed
waivers.

## Fixed findings

| ID   | Severity | Defect                                                                                                           | Reproducer / regression test                                                                                                                                                                                               | Fix commit                      | Status                                   |
| ---- | -------- | ---------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------- | ---------------------------------------- |
| F-01 | high     | AST aliases/introspection bypassed shell/process refusal                                                         | `getattr(sys.modules['os'],'system')`, dunders, importlib, operator; `test_ast_blocks_aliases_introspection_ctypes_and_runtime_imports`                                                                                    | base c7fba9c                    | fixed, verified T-16 corpus 63/63 denied |
| F-02 | high     | audit guard missed `/proc/self/fd` sensitive path probes                                                         | in-process terminal `open('/proc/self/fd/0')`; `test_in_process_terminal_guard_blocks_proc_fd_and_allows_typed_tools`                                                                                                      | base c7fba9c                    | fixed                                    |
| F-03 | high     | program env-split/shebang-split bypassed shell refusal                                                           | `env -S 'sh -c true'`, `--split-string=` shebang; `test_program_policy_refuses_env_split_and_shell_argv`, `test_program_policy_refuses_shebang_shell_forms`                                                                | base c7fba9c                    | fixed                                    |
| F-04 | high     | copied/renamed shell binary bypassed program shell refusal                                                       | copy `sh` to `notshell`; `test_program_policy_refuses_shell_symlink_copy_and_host_has_no_side_effect`                                                                                                                      | base c7fba9c                    | fixed                                    |
| F-05 | medium   | `pidfd_getfd` syscall missing from seccomp deny list                                                             | direct syscall 438 in corpus fixture; kernel probe returns EPERM                                                                                                                                                           | base c7fba9c                    | fixed                                    |
| F-06 | high     | concurrent Python runs corrupted shared stdio                                                                    | concurrent alpha/beta runs; `test_concurrent_terminal_runs_isolate_output_and_restore_stdout`                                                                                                                              | base d5a12c7                    | fixed                                    |
| F-07 | high     | terminal delta sequence reused after consume/reload                                                              | `test_delta_sequence_survives_consume_and_reload` baseline seq 1 <= 1                                                                                                                                                      | base d5a12c7                    | fixed                                    |
| F-08 | medium   | run-start state delta missing                                                                                    | `test_run_start_emits_running_state_delta`                                                                                                                                                                                 | base d5a12c7                    | fixed                                    |
| F-09 | medium   | duplicate active notification subscriptions                                                                      | duplicate `terminal_notify` while running; `test_duplicate_notify_while_running_reuses_active_subscription`                                                                                                                | base d5a12c7                    | fixed                                    |
| F-10 | high     | restart reload did not publish interrupted notifications for active subscriptions                                | `test_restart_reload_publishes_interrupted_notification_for_active_subscription`                                                                                                                                           | base d5a12c7                    | fixed                                    |
| F-11 | medium   | package generation hash ignored package content changes                                                          | `test_package_generation_hash_tracks_package_content`; old hash stayed `gen-8cc198148bce1d33`                                                                                                                              | base db64c9f                    | fixed                                    |
| F-12 | high     | replay audit omitted live artifact records                                                                       | T-17 baseline `e237350` failed `test_live_reexecution_audit_appends_artifact_records`                                                                                                                                      | base b2ab4eb                    | fixed                                    |
| F-13 | medium   | generation component mismatch caused false live-reexecution divergence                                           | old component `tool-01143e...` vs journal `replgen-8525129e920a`; `test_live_reexecution_matches_controlled...`, `test_recorded_generation_components_restore_config_from_snapshot`                                        | base db64c9f                    | fixed                                    |
| F-14 | medium   | reload-under-load controller updated legacy packages without immutable snapshot                                  | old `test_reload_under_load_stress_covers_failure_swap_permissions_and_drain` failed; snapshot staging fixed                                                                                                               | base db64c9f                    | fixed                                    |
| F-15 | low      | golden snapshots/schema omitted T-29 environment field                                                           | `test_golden_snapshots_zero_one_many_states_and_compact_budget`; contract schema updated                                                                                                                                   | base db64c9f + umbrella 0ae0edb | fixed                                    |
| F-16 | low      | notification quiet-hours test depended on wall-clock UTC hour                                                    | old test with 22..6 failed at 18:00 UTC (`refused` vs `quiet_hours`); always-quiet 0/0 window                                                                                                                              | daemon fa1e503                  | fixed                                    |
| F-17 | medium   | Web replay journal rendered every historical run for large sessions                                              | 5000-event snapshot produced 639840 DOM bytes; bounded to 64 runs; `large_terminal_output_render_is_bounded_and_fast`                                                                                                      | daemon fa1e503                  | fixed                                    |
| F-18 | high     | interrupted Python terminal could not resume after restart                                                       | old `terminal_run` returned `terminal.invalid_state main is interrupted, not idle`; `test_restart_interrupted_python_terminal_resumes_on_next_run`                                                                         | base 4592f0f                    | fixed                                    |
| F-19 | high     | same-second same-size REPL-Tool rewrite served stale bytecode                                                    | old reload returned v1 after v1->v2 same-size/mtime rewrite; `test_reload_ignores_same_second_same_size_bytecode_cache`                                                                                                    | base 4592f0f                    | fixed                                    |
| F-20 | low      | stale TUI unit test expected a default plugin region overlay after T-33 made host-default rendering overlay-free | `cargo test -p replen-tui --lib` failed `region_overlay_control_rejects_protected_and_invalid_documents_atomically` on the acceptance revision; test aligned with host-default rendering and rollback assertions preserved | tui 90af6da                     | fixed, TUI lib 90 passed                 |

Earlier T-16 findings F-01..F-05 are detailed with reproducers and residual
risks in [security/adversarial-corpus.md](security/adversarial-corpus.md);
T-15 stress findings and trace artifacts are summarized in
/tmp/opencode/evidence/T-15/summary.md and docs/security/terminal-stress.md;
T-17 replay findings are in [security/replay-divergence.md]
(security/replay-divergence.md) and /tmp/opencode/evidence/T-17/summary.md.

## Failing-before and passing-after evidence

- `/tmp/opencode/evidence/T-16/`: baseline failing logs and adversarial-report.json
  (63/63 denied side-effect free).
- `/tmp/opencode/evidence/T-15/`: baseline failing logs for six stress defects
  and 1000 general + 100 reload schedules passing.
- `/tmp/opencode/evidence/T-17/`: baseline-fail.log for live artifact audit and
  passing replay diagnostics/generation suites.
- `/tmp/opencode/evidence/T-25/failing-before-runtime.log`: old source 0e0f67b
  reproducers for F-18 (resume) and F-19 (stale bytecode).
- `/tmp/opencode/evidence/T-25/failing-before-generation.log`: old source
  0e0f67b F-13 component mismatch and F-11 package hash unchanged.
- `/tmp/opencode/evidence/T-25/failing-before-other.log` and
  `failing-before-golden.log`: F-16 clock/hour reproducer, F-17 observed DOM
  failure and F-15 golden mismatch.
- Passing-after: T-35 base-terminal-tests.log (67 passed), T-23 base-regression-
  tests.log (5 passed), T-35 web-notification-test.log, T-35 ui-web-tests.log,
  T-23 run logs, T-16/T-15/T-17 suite logs.

## Deferred / residual items

- None open in this register. Owner-gated QA-05 third-party penetration test and
  security sign-off remain in the production plan; residual operational notes
  (renamed shell binaries are not identified by content beyond the known-shell
  SHA-256 set; production terminal boundary is Landlock+seccomp+netns in
  `replen-sandbox-exec`, not the in-process test host) are documented in
  security/terminal-\*.md and carried by QA-05.

## Review sign-off (E-25.4)

Security/correctness reviewer: opencode, 2026-12-25. Reviewed all register
entries against the failing-before logs, regression tests and fix commits;
confirmed no known regression in implicit defaults, read-only observer access,
secret redaction, replay immutability or hot-reload generation semantics.
Targeted affected suites and gates exited 0 (see evidence logs); full gates
were not run per user direction.
