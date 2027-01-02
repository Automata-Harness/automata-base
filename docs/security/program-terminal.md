# Program terminal direct-argv security review (T-07)

Date: 2026-12-25. Status: implemented and verified by T-07.

## Boundary

Program terminals are a separate terminal kind in the same Chat Session
registry and id namespace. `terminal_start` and `replen.terminal.start`
accept only explicit `argv`, a workspace-relative virtual `cwd`, an allowlisted
`env` object and optional initial `stdin`. There is no command string, shell
parsing, globbing, redirection, interactive PTY or post-start stdin channel.

The Python implementation of the policy is
`components/base/python/replen_runtime/program_policy.py`; the host runner
is in `components/base/python/replen_runtime/terminal_host.py`.

## Shell refusal matrix

Refused with typed `replen.policy.shell_forbidden` before any process starts:

- shell interpreter names in argv[0] or the resolved target:
  `sh`, `bash`, `dash`, `zsh`, `fish`, `rbash`, `ksh`, `mksh`,
  `ash`, `hush`, `yash`, `posh`, `csh`, `tcsh`, `pwsh`,
  `powershell`, `cmd`, `cmd.exe`;
- symlinks whose invoked name or resolved target names a shell;
- `busybox` and multicall names (`busybox.static`, `busybox-hush`,
  `hush`, nested `busybox busybox hush` spellings);
- shell-script shebang executables including `#!/bin/sh`,
  `#!/usr/bin/env bash` and `#!/usr/bin/env -S sh -c`;
- `env` wrappers whose command token is a shell name.

The refusal is checked against both the invoked name and the resolved target,
so a harmless-looking name pointing at a shell or a shell-named link pointing at
a harmless binary is refused. A refused start leaves the terminal `idle` and
leaves no child process or file side effect.

## Approved command profiles

Approved program commands are direct argv profiles for project tools, for
example:

- Python tests: `[sys.executable, "-m", "pytest", "-q", "test_file.py"]`
- Cargo tests/builds: `["cargo", "test", "--locked"]`
- Go tests/builds: `["go", "test", "./..."]`
- project scripts invoked through a non-shell interpreter, for example
  `[sys.executable, "script.py", "arg"]`

Each profile runs with workspace-relative `cwd`, a minimal environment built
from the allowlist (`PATH`, `HOME`, `TMPDIR`, locale, toolchain cache and
Python flags; unknown keys are refused), and no shell command construction.

## Internal-shell caveat

Build and test tools invoked as child programs (Cargo, pytest plugins, make,
compilers and similar) may internally invoke a shell or run project scripts.
The harness never constructs or offers a shell command string; the direct-argv
boundary prevents the model from writing shell syntax, while child tools keep
their own documented behavior. Shell scripts invoked directly by shebang are
still refused.

## Process supervision, bounds and restart

Each program runs in its own session/process group
(`start_new_session=True`); interrupt and terminate send `SIGKILL` to the
whole process group, so children spawned by the program are reaped with it.
Model-visible stdout and stderr are each bounded to 16 KiB; full streams are
stored as sha256 artifacts readable by digest. Results report exit status,
duration, cursor and truncation. The result schema is
`replen.program-terminal-result.v1`.

On daemon restart, `TerminalHost.restart_cleanup()` marks live terminals
`interrupted` (never `idle`) and kills live program process groups. Restart
cleanup runs before the host accepts new terminal operations.

## Residual risks

- The current host adapter uses process-group supervision and a
  `pgroup:<chat>:<terminal>` label in the schema's `cgroup` field; kernel cgroup
  attachment and daemon sandbox integration remain for the daemon/T-16 hardening
  pass. Fail-closed sandbox requirements for Python terminals are unchanged.
- No interactive PTY or post-start stdin is provided by design.
- Red-team corpus coverage of wrapper and multicall edge cases continues in
  T-16; this review covers the T-07 matrix and documents the boundary.
