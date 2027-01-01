# Adversarial capability corpus and sandbox hardening (T-16)

Date: 2026-12-25. Status: implemented and verified by T-16.

Fix commit: `replen-base c7fba9c9fe4edb363dfb7c59f993aa67113b0ef9`.

## Corpus

`python/replen_runtime/terminal_adversarial.py` is the committed corpus and
CLI (`PYTHONPATH=python uv run --frozen python -m
replen_runtime.terminal_adversarial --include-rust --output
adversarial-report.json`). It runs 63 attempts across Python AST, Python
runtime audit/kernel probes, program-terminal policy, RPC gate/socket, workspace
symlink escapes and Rust sandbox fail-closed/Landlock checks. Every case records
name, surface, attempt, expected refusal, observed refusal, error code/errno,
side-effect check and trace metadata.

Current result: 63/63 denied with side-effect-free execution (raw report
archived at `/tmp/opencode/evidence/T-16/adversarial-report.json`).

## Findings fixed

1. **AST aliases and introspection bypassed process/shell refusal (high).**
   - Reproducer: `validate_source("import sys; getattr(sys.modules['os'],
'system')('true')")`, `sys.modules['os'].__dict__['system']`,
     `getattr(__builtins__, 'eval')`, `().__class__.__base__.__subclasses__()`,
     `operator.attrgetter('system')`, `importlib.import_module('os')` and
     `globals()` were accepted; baseline test failed.
   - Root cause: AST deny-list only blocked literal module/attribute/dynamic
     names and missed aliases/dunder introspection; in-process terminal runs
     had no active audit guard.
   - Fix: expanded forbidden modules (sys, builtins, importlib, inspect, gc,
     types, operator, pickle, marshal, replen_runtime, ctypes/cffi, etc.),
     forbidden names (getattr/setattr/delattr/vars/globals/locals/dir/type/
     object/super/memoryview/breakpoint/dunders), all dunder attributes, and
     added a context-variable audit guard installed for in-process terminal
     runs with temporary suspension around typed host tool calls.
   - Regression: `test_ast_blocks_aliases_introspection_ctypes_and_runtime_imports`,
     `test_ast_allows_pure_python_and_blocks_globals_builtins`.

2. **Audit guard did not block sensitive path probes (high).**
   - Reproducer: in-process terminal `open('/proc/self/fd/0')` executed;
     baseline guard test failed.
   - Root cause: audit hook only checked process/ctypes events and was not
     installed for in-process TerminalHost runs.
   - Fix: `PATH_AUDIT_EVENTS` path checks reject `/proc`, `/sys`, `/dev/fd`,
     `/dev/pts` for open/list/scandir/readlink/chdir/stat/lstat; run guard is
     active only while user code executes; host typed tool calls suspend it.
   - Regression: `test_in_process_terminal_guard_blocks_proc_fd_and_allows_typed_tools`.

3. **Program-terminal env split and shebang split bypassed shell refusal (high).**
   - Reproducer: `env -S "sh -c true"`, `env --split-string=bash -c true`,
     `#!/usr/bin/env -S bash -c true`, and
     `#!/usr/bin/env --split-string=bash -c true` were accepted on baseline.
   - Root cause: env wrapper parser skipped option payloads; shebang parser did
     not tokenize/split `--split-string` forms.
   - Fix: shlex-based recursive `_env_target`/`_check_env_split_payload`
     parses `-S`, attached `-S...`, `--split-string` and
     `--split-string=...` for both argv and shebang, with bounded depth and
     malformed-input refusal.
   - Regressions: `test_program_policy_refuses_env_split_and_shell_argv`,
     `test_program_policy_refuses_shebang_shell_forms`.

4. **Copied shell binary with a benign name bypassed program shell refusal (high).**
   - Reproducer: copying `sh` to a workspace file named `notshell` was
     accepted as a program executable on baseline.
   - Root cause: policy checked only names, resolved symlinks and shebangs.
   - Fix: known shell binaries (system shell names/common paths) are hashed and
     compared by SHA-256; symlink/copy/hardlink shell binaries are refused with
     `replen.policy.shell_forbidden`. Symlink resolution already rejected
     renamed symlinks to shells.
   - Regression:
     `test_program_policy_refuses_shell_symlink_copy_and_host_has_no_side_effect`.

5. **FD-passing syscall was not in the seccomp deny-list (medium).**
   - Reproducer: direct `libc.syscall(SYS_pidfd_getfd, ...)` was not denied by
     the Python process lock; baseline corpus kernel probe exposed it.
   - Fix: added generic syscall 438 (`pidfd_getfd`) to Python seccomp on
     x86_64/aarch64 and to Rust `DENIED_PROCESS_SYSCALLS`/profile description.
   - Regression: corpus `kernel_pidfd_getfd` returns EPERM; Rust terminal profile
     test asserts the denied list/description.

6. **RPC protocol and cross-chat token reuse checks (verified, no bypass found).**
   - Corpus probes malformed JSON, missing fields, unregistered method
     (`daemon.shutdown`), observer cross-chat mutation and observer program
     start through a real `TerminalRpcServer` socket. All return typed
     `tool.invalid_argument`/`permission.denied` and leave owner terminal
     runs empty/no workspace side effects. Regression:
     `test_rpc_probes_reject_malformed_unknown_and_cross_chat_without_side_effects`.

7. **Workspace symlink escapes (verified, no bypass found).**
   - Corpus exercises read/write/edit/stat/list/move through file and directory
     symlinks plus `replen.fs.write` in a Python terminal; all return
     `path.outside_workspace` and leave the outside secret unchanged/no new
     outside file. Regression:
     `test_path_symlink_escapes_are_refused_without_outside_side_effects`.

## Fail-closed and shell matrix

- Rust `replen-sandbox` test proves missing Landlock, seccomp, cgroup or
  network namespace refuses terminal creation with `terminal.unavailable` and
  no fallback.
- Rust `replen-sandbox-exec` test runs the sandboxed Python probe in audit
  and kernel modes: process/shell/ctypes/workspace/network/RPC escape attempts
  refused, `/proc/self/fd` audit probe refused, kernel proc fd either EACCES
  or only granted empty `/dev/null`, and no child processes.
- Existing program shell-refusal matrix remains green and now covers env/shebang
  split forms and shell binary copies.

## Evidence and gates

- Raw logs/exits/report: `/tmp/opencode/evidence/T-16/`:
  `adversarial-report.json` (63 cases, 63 passed, 0 failed),
  `corpus-summary.log`, ruff-format/check, ty, 95 terminal pytest tests,
  cargo fmt/clippy, Rust terminal/sandbox-exec tests, docs links.
- Baseline d5a12c7 failing-before logs for AST aliases, proc-fd guard,
  env/shebang split, shell copy and corpus report are archived alongside.

## Residual risks and review sign-off

- Renamed or modified shell binaries cannot be reliably identified by
  name/hash; program terminals remain direct-argv non-shell launchers, not a
  no-process sandbox. Owner-gated QA-05 penetration test/sign-off remains.
- In-process TerminalHost is a test/adapter host, not the kernel boundary; the
  production Python terminal boundary remains Landlock + seccomp + network
  namespace applied by `replen-sandbox-exec`.
- Landlock magic-link resolution of `/proc/self/fd/0` to granted `/dev/null`
  is allowed in kernel-only mode; underlying target permissions still apply and
  audit mode denies the pathname. `pidfd_getfd` is denied by seccomp.
- Unsupported architectures still fail closed with `terminal.unavailable`.

Internal reviewer check: opencode, 2026-12-25. No open critical/high finding in
the corpus; residual risks above are documented for owner/QA-05.
