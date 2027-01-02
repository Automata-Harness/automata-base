# Python terminal sandbox security review notes

Date: 2026-12-25. Scope: T-03 no-shell Python terminal launch profile and
capability lock. This is an internal review record, not an independent audit.

## Assets and trust boundaries

- **Assets**: host filesystem outside the runtime/scratch grants, workspace
  source and secrets, daemon RPC endpoint, network routes, process table and
  parent daemon resources.
- **Untrusted actor**: model-generated Python code inside a terminal and any
  process/network/native-library API it attempts to reach.
- **Boundaries**: Landlock filesystem ruleset, user/network namespace with
  network off, seccomp deny-list installed with `no_new_privs`, terminal AST
  policy, CPython audit hook and the scoped RPC method gate. Seccomp and
  Landlock are enforcement; AST and audit hook provide typed
  `replen.policy.shell_forbidden` diagnostics.

## Controls verified

- **Fail-closed capability lock**: `TerminalSandboxProfile::build` refuses with
  `terminal.unavailable` when Landlock, seccomp, cgroup capability or network
  namespace is missing; there is no unconfined fallback.
  (`crates/replen-sandbox/tests/terminal.rs`.)
- **Filesystem scope**: profile grants runtime root read-only, private scratch
  read-write, a dedicated scoped RPC socket file read-write, system runtime
  paths and four safe devices; the workspace and its secret are outside every
  grant. Landlock off mode denies pathname Unix sockets except an explicit
  read-write grant on the socket file itself (ABI 9+), tested in
  `crates/replen-sandbox-exec/src/landlock.rs` and the integration suite.
- **Process/shell denial**: seccomp denies fork, vfork, clone, clone3, execve
  and execveat. AST policy and audit hook refuse `os.system`, `os.fork`,
  `os.posix_spawn`, `subprocess.Popen`, `pty.spawn`, `ctypes` native calls,
  direct execve and shell binaries before or at the syscall, with
  `replen.policy.shell_forbidden`; pure Python and allowed `replen.*`
  attribute calls still execute. Harmless strings/docstrings mentioning shell
  words are not refused.
- **Network isolation**: network-off user/network namespace gives no route to
  external sockets; the scoped RPC Unix socket remains reachable via its
  explicit grant.
- **No child/zombie**: failed process attempts leave no child (waitpid returns
  ECHILD) and no process outlives the probe.
- **Unregistered RPC**: `TerminalRpcGate` refuses unknown methods with
  `permission.denied`; only the closed terminal tool allowlist is accepted.
- **Runtime gate**: Python AST/audit/RPC tests and Rust Landlock/seccomp
  integration tests run under the sandbox launcher with the confined process
  attempting every escape path.

## Findings and residual risks

No critical or high finding remained open from this internal pass. Residual
risks are tracked for later plan items or owner/deployment action:

- Seccomp syscall numbers are defined for x86_64 and aarch64 only; other
  architectures refuse terminal creation as `terminal.unavailable`.
- Cgroup resource limits are carried and required by the profile; the terminal
  supervisor wiring that attaches the process to that cgroup lands with the
  terminal lifecycle item (T-06). A host without cgroup capability refuses at
  profile build time.
- Landlock/seccomp rely on host kernel support; degraded hosts fail closed
  rather than running unconfined.
- Network-off uses an unprivileged user/network namespace; hosts that forbid
  unprivileged user namespaces refuse launcher start and terminal creation.
- Independent penetration testing/security sign-off remains owner-gated under
  QA-05.

## T-16 adversarial follow-up

The T-16 corpus (`docs/security/adversarial-corpus.md`) added AST alias/
introspection hardening, in-process terminal audit guard for sensitive paths,
env/shebang split-string parsing, shell-binary copy detection and
`pidfd_getfd` seccomp denial; 63/63 corpus cases are denied side-effect-free.
The residual risks section there covers renamed/modified shell binaries and
the in-process host versus kernel boundary.

## Evidence

`/tmp/opencode/evidence/T-03/` holds Rust fmt/clippy/test logs, Python
pytest/ruff/ty logs, the confined sandbox integration log, and this review
record.
